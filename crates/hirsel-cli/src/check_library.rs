//! Internal confined worker entry point for registry `check_library` admission
//! (`docs/spec/registry.md` §2).
//!
//! Reads one binary length-delimited request from stdin, enforces all input
//! caps before allocating, verifies every Phase 0 library root (`Root::of`),
//! decodes every `C` with the canonical decoder (`package_content.rs`), refusing a
//! minimum Hirsel this toolchain does not satisfy (MIN-4),
//! verifies the tested closure with CAC-2, validates verified
//! release history for floor (and optional exact) children, runs the
//! target-independent library front-end + §11 CoreIR authority card check, and
//! emits RFC 8785 canonical JSON for `CheckedLibrary` on stdout.

use bytes::Bytes;
use hirsel_core_driver::checked::RejectedCheck;
use hirsel_core_driver::{CheckProduct, CheckRequest, Driver};
use hirsel_core_ids::ContentHash;
use hirsel_pkg::package_content::{
    Binding, CHARGE, Content, Id, Library, PackageArchive, Root, check_library_closure,
};
use hirsel_pkg::package_dir::PackageDir;
use hirsel_pkg::package_manifest::name::{self as names, Version};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufReader, Write};
use std::path::PathBuf;

pub(crate) use hirsel_compiler::check_library::WORKER_ARG;
use hirsel_compiler::check_library::wire::*;

#[derive(Serialize)]
struct CheckedHeader<'a> {
    identity: String,
    version: String,
    min_hirsel: String,
    charge: &'a str,
}

pub(crate) fn run_worker(compiler: hirsel_core_ids::CompilerIdentity) -> i32 {
    if writeln!(
        hirsel_guard::output::stderr().lock(),
        "{ID_PREFIX}{}",
        compiler.0
    )
    .is_err()
    {
        return 2;
    }
    match execute(compiler) {
        Ok((json_bytes, files)) => {
            let mut stdout = hirsel_guard::output::stdout().lock();
            if let Err(error) = stdout.write_all(&json_bytes).and_then(|()| stdout.flush()) {
                let _ = writeln!(
                    hirsel_guard::output::stderr().lock(),
                    "check_library: write reply: {error}"
                );
                return 2;
            }
            let _ = writeln!(
                hirsel_guard::output::stderr().lock(),
                "{CHECKED_PREFIX}{files}"
            );
            0
        }
        Err(Failure::Rejected(message)) => {
            let _ = writeln!(hirsel_guard::output::stderr().lock(), "{message}");
            1
        }
        Err(Failure::Unsupported(reason)) => {
            let _ = writeln!(
                hirsel_guard::output::stderr().lock(),
                "{UNSUPPORTED_PREFIX}{reason}"
            );
            2
        }
        Err(Failure::Minimum { required, running }) => {
            let _ = writeln!(
                hirsel_guard::output::stderr().lock(),
                "{MINIMUM_PREFIX}{required} {running}"
            );
            2
        }
        Err(Failure::InputLimit(reason)) => {
            let _ = writeln!(
                hirsel_guard::output::stderr().lock(),
                "{LIMIT_INPUT_PREFIX}{reason}"
            );
            2
        }
        Err(Failure::OutputLimit(reason)) => {
            let _ = writeln!(
                hirsel_guard::output::stderr().lock(),
                "{LIMIT_OUTPUT_PREFIX}{reason}"
            );
            2
        }
        Err(Failure::Unavailable(reason)) => {
            let _ = writeln!(
                hirsel_guard::output::stderr().lock(),
                "check_library: unavailable: {reason}"
            );
            2
        }
    }
}

/// The canonical reply and the number of source files checked for it.
fn execute(compiler: hirsel_core_ids::CompilerIdentity) -> Result<(Vec<u8>, usize), Failure> {
    hirsel_compiler::check_library::seal_worker()
        .map_err(|e| Failure::Unavailable(e.to_string()))?;
    let stdin = io::stdin();
    let mut entries = BTreeMap::new();
    let (head, history, reply_limit) =
        read_wire_request(BufReader::new(stdin.lock()), |claimed: Root, raw| {
            let root = Root::of(&raw);
            if root != claimed {
                return Err(Failure::Rejected(format!(
                    "root mismatch: expected {claimed}, computed {root}"
                )));
            }
            if entries.contains_key(&root) {
                return Err(Failure::Rejected(format!("duplicate package root {root}")));
            }
            let raw = Bytes::from(raw);
            let running = hirsel_pkg::installed::running_version()
                .map_err(|e| Failure::Unavailable(format!("toolchain version: {e}")))?;
            if let Some(minimum) = Content::unsatisfied_minimum(&raw, running) {
                return Err(Failure::Minimum {
                    required: minimum.to_string(),
                    running: running.to_string(),
                });
            }
            let content = Content::decode_for(&raw, false, running)
                .map_err(|e| Failure::Rejected(format!("content {root}: {e}")))?;
            entries.insert(
                root,
                Library {
                    content,
                    encoded: Bytes::new(),
                },
            );
            Ok(())
        })?;
    let (checked, files) = check_library(compiler, head, entries, history)?;
    Ok((bounded_canonical_json(&checked, reply_limit)?, files))
}

fn check_library(
    compiler: hirsel_core_ids::CompilerIdentity,
    actual_head: Root,
    entries: BTreeMap<Root, Library>,
    rows: Vec<WireHistory<Root>>,
) -> Result<(Value, usize), Failure> {
    check_library_closure(actual_head, &entries).map_err(Failure::Rejected)?;
    check_history(rows, actual_head, &entries)?;

    let archive = PackageArchive {
        head: actual_head,
        entries,
        docs: None,
    };
    let head_entry = &archive.entries[&archive.head].content;
    let head_id = head_entry.id.clone();
    let head_version = head_entry.version.clone();
    let head_min_hirsel = head_entry.min_hirsel;
    let head_bindings = head_entry.bindings.clone();
    let app = PackageDir::from_archive(
        &archive,
        hirsel_core_driver::installation::installed_packages,
    )
    .map_err(classify_archive_error)?;
    drop(archive);
    let needs_std = app.needs_std();
    let store = worker_store_path()?;
    let mut check_request = CheckRequest::from_app(app, None, &store)
        .map_err(|error| Failure::Unavailable(format!("prepare check request: {error}")))?;
    check_request.entry = None;
    // Every package below the head is read from its image (PKG §10): one the
    // toolchain shipped, one this host checked before, or one checked now.
    let mut files = 0;
    if needs_std && let Some((installed, image)) = discover_installed_std(compiler)? {
        check_request
            .use_image(image)
            .map_err(|error| Failure::Unavailable(format!("load installed std image: {error}")))?;
        let mut checked = vec![installed.images()];
        checked.extend(std::env::var_os(IMAGES_ENV).map(PathBuf::from));
        let produced = match std::env::var_os(STAGING_ENV) {
            Some(staging) => PathBuf::from(staging),
            None => store.with_file_name("images"),
        };
        files = hirsel_core_driver::image::use_package_images(
            compiler,
            &mut check_request,
            Some(&head_id.compiler_id()),
            &hirsel_core_driver::image::ImageStores {
                checked: &checked,
                produced: &produced,
            },
            None,
            &mut hirsel_core_driver::Meter::new(false),
        )
        .map_err(classify_driver_error)?
        .unwrap_or(0);
    }
    let mut driver = Driver::new(compiler);
    let product = match driver.check_for_authority(check_request) {
        Ok(product) => product,
        Err(error) => return Err(classify_driver_error(error)),
    };
    if !product.accepted() {
        return Err(Failure::Rejected(render_product_diagnostics(&product)));
    }
    if let Some(refusal) = product.authority_refusal() {
        return Err(Failure::Rejected(refusal.to_owned()));
    }
    files += product.files.len();

    // 6. Project CheckedLibrary: header, C-order bindings, unfiltered
    //    InterfaceV1, and §11 CoreIR authority Card.
    let interface = hirsel_core_driver::diagnostics::interface::unfiltered_interface(
        &product,
        head_id.compiler_id(),
    )
    .map_err(|error| Failure::Unavailable(format!("project interface: {error}")))?;
    let card = product
        .authority_cards()
        .get(&head_id.compiler_id())
        .cloned()
        .unwrap_or_default();
    let authority = hirsel_cli_package::package_audit::project_card(&card);

    let bindings: Vec<Value> = head_bindings
        .iter()
        .map(|(alias, (bound_id, binding))| match binding {
            Binding::Toolchain => serde_json::json!([alias, bound_id.to_string(), "toolchain"]),
            Binding::Exact(tested) => {
                serde_json::json!([
                    alias,
                    bound_id.to_string(),
                    "exact",
                    ContentHash(tested.0).to_string()
                ])
            }
            Binding::Floor {
                tested,
                minor,
                patch,
            } => serde_json::json!([
                alias,
                bound_id.to_string(),
                "floor",
                ContentHash(tested.0).to_string(),
                format!("{}.{minor}.{patch}", bound_id.major)
            ]),
        })
        .collect();

    let header = CheckedHeader {
        identity: head_id.to_string(),
        version: head_version.to_string(),
        min_hirsel: head_min_hirsel.to_string(),
        charge: CHARGE,
    };

    Ok((
        serde_json::json!({
            "root": ContentHash(actual_head.0).to_string(),
            "header": header,
            "bindings": bindings,
            "interface": interface,
            "authority": authority,
        }),
        files,
    ))
}

fn check_history(
    rows: Vec<WireHistory<Root>>,
    head_root: Root,
    entries: &BTreeMap<Root, Library>,
) -> Result<(), Failure> {
    let mut verified = BTreeSet::new();
    for row in rows {
        if !valid_origin(&row.origin) {
            return Err(Failure::Rejected(format!(
                "invalid registry origin {:?} in history",
                row.origin
            )));
        }
        let identity = parse_scoped_id(&row.identity).ok_or_else(|| {
            Failure::Rejected(format!(
                "invalid package identity {:?} in history",
                row.identity
            ))
        })?;
        let version = Version::parse(&row.version).ok_or_else(|| {
            Failure::Rejected(format!("invalid version {:?} in history", row.version))
        })?;
        if version.major != identity.major {
            return Err(Failure::Rejected(format!(
                "history version {} does not match identity {}",
                version, identity
            )));
        }
        if row.root == head_root {
            return Err(Failure::Rejected(format!(
                "history must not reference head root {}",
                ContentHash(row.root.0)
            )));
        }
        let Some(child) = entries.get(&row.root) else {
            return Err(Failure::Rejected(format!(
                "history references root {} not present in closure",
                ContentHash(row.root.0)
            )));
        };
        if child.content.id != identity {
            return Err(Failure::Rejected(format!(
                "history identity {} does not match decoded child {} for root {}",
                identity,
                child.content.id,
                ContentHash(row.root.0)
            )));
        }
        if child.content.version != version {
            return Err(Failure::Rejected(format!(
                "history version {} does not match decoded child version {} for {} ({})",
                version,
                child.content.version,
                child.content.id,
                ContentHash(row.root.0)
            )));
        }
        if !verified.insert(row.root) {
            return Err(Failure::Rejected(format!(
                "duplicate history entry for root {}",
                ContentHash(row.root.0)
            )));
        }
    }
    for library in entries.values() {
        let content = &library.content;
        for (alias, (id, binding)) in &content.bindings {
            let Binding::Floor {
                tested,
                minor,
                patch,
            } = *binding
            else {
                continue;
            };
            let required = Version {
                major: id.major,
                minor,
                patch,
                pre: String::new(),
            };
            let child = &entries[&tested].content;
            if child.version != required {
                return Err(Failure::Rejected(format!(
                    "{}: floor binding {alias} = {id} requires tested version {required}, but child header declares {}",
                    content.id, child.version
                )));
            }
            if !verified.contains(&tested) {
                return Err(Failure::Rejected(format!(
                    "{}: floor binding {alias} = {id} ({tested}) is missing verified release history",
                    content.id
                )));
            }
        }
    }
    Ok(())
}

fn parse_scoped_id(text: &str) -> Option<Id> {
    let (name, major_text) = text.rsplit_once('@')?;
    if !names::scoped(name) || major_text.is_empty() {
        return None;
    }
    if (major_text.len() > 1 && major_text.starts_with('0'))
        || !major_text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let major = major_text.parse::<u32>().ok()?;
    Some(Id {
        name: name.to_owned(),
        major,
    })
}

#[test]
fn history_accepts_canonical_single_label_registry_origin() {
    assert!(valid_origin("https://registry:8443"));
    assert!(!valid_origin("https://registry:443"));
}

/// `registry.md` §1: HTTPS origin with lowercase DNS host, no userinfo, path,
/// query or fragment, and default port (443) omitted.
fn valid_origin(origin: &str) -> bool {
    hirsel_pkg::origin::Origin::parse(origin).is_ok_and(|parsed| parsed.to_string() == origin)
}

fn worker_store_path() -> Result<PathBuf, Failure> {
    let cwd = std::env::current_dir()
        .map_err(|error| Failure::Unavailable(format!("read worker cwd: {error}")))?;
    Ok(cwd.join("store"))
}

/// The installation this worker runs from and its std image.
fn discover_installed_std(
    compiler: hirsel_core_ids::CompilerIdentity,
) -> Result<
    Option<(
        hirsel_core_driver::installation::Installed,
        std::sync::Arc<hirsel_core_driver::CoreImage>,
    )>,
    Failure,
> {
    let installed = match hirsel_host_tools::compiler_executable()
        .and_then(|executable| hirsel_core_driver::installation::Installed::discover(&executable))
    {
        Ok(Some(installed)) => installed,
        Ok(None) => return Ok(None),
        // A bare worker under confinement may not have read access to its parent
        // directory when no toolchain prefix exists; fall back to bundled std.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            return Err(Failure::Unsupported(error.to_string()));
        }
        Err(error) => {
            return Err(Failure::Unavailable(format!(
                "discover installed toolchain: {error}"
            )));
        }
    };
    let image = installed
        .product(compiler, "std")
        .map_err(|error| Failure::Unavailable(format!("load installed std product: {error}")))?;
    Ok(image.map(|image| (installed, image)))
}

fn classify_archive_error(error: io::Error) -> Failure {
    let message = crate::toolchain::diagnostic(&error);
    if error.kind() == io::ErrorKind::Unsupported {
        Failure::Unsupported(message)
    } else {
        Failure::Rejected(message)
    }
}

fn classify_driver_error(error: io::Error) -> Failure {
    if let Some(rejected) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<RejectedCheck>())
    {
        return Failure::Rejected(render_product_diagnostics(&rejected.product));
    }
    Failure::Rejected(error.to_string())
}

fn render_product_diagnostics(product: &CheckProduct) -> String {
    let mut lines = Vec::new();
    for refusal in &product.diagnostics {
        match product.render_refusal(refusal) {
            Ok(text) => lines.push(text),
            Err(error) => lines.push(format!("{}: {error}", refusal.rule)),
        }
    }
    for resource in &product.resources {
        let site = product
            .render_site(&resource.primary)
            .unwrap_or_else(|_| "<unknown>".into());
        lines.push(format!("{site}: resource {}", resource.message));
    }
    for gap in &product.incomplete {
        let site = product
            .render_site(&gap.primary)
            .unwrap_or_else(|_| "<unknown>".into());
        lines.push(format!("{site}: incomplete {}", gap.message));
    }
    if lines.is_empty() {
        "library check failed".into()
    } else {
        lines.join("\n")
    }
}
