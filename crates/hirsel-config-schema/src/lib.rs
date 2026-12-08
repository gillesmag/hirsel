//! Versioned toolchain-owned data schemas and their generated Rust projections.
pub use hirsel_data::Report;
pub mod deployment;
pub mod install_layout;
pub mod launch;
pub mod rules;
pub mod runner_profile;
mod vector;
pub use vector::{compose as vector_package, compose_static as vector_static_package};

pub use hirsel_data::{Descriptor, Document, Edit, Limits, PathPart, quote};
use serde_json::Value;
#[cfg(test)]
hirsel_guard::install!();

/// The typed Rust projection of a root. Each implementation pins one descriptor.
pub trait Config: Sized {
    fn schema() -> &'static Descriptor;
    fn from_value(value: &Value) -> Option<Self>;
    fn read(bytes: &[u8], limits: Limits) -> Result<Self, Report> {
        let document = hirsel_data::decode(bytes, &[Self::schema()], limits)?;
        Ok(Self::from_value(&document.value).expect("schema-generated projection"))
    }
    /// [`hirsel_data::structure`]: build tooling's discovery read, which runs
    /// no validation rule.
    fn structure(bytes: &[u8]) -> Result<Self, Report> {
        let document = hirsel_data::structure(bytes, &[Self::schema()], Limits::default())?;
        Ok(Self::from_value(&document.value).expect("schema-generated projection"))
    }
}

fn sequence<T>(v: &Value, f: impl Fn(&Value) -> Option<T>) -> Option<Vec<T>> {
    v.as_array()?.iter().map(f).collect()
}
fn pairs<T>(v: &Value, f: impl Fn(&Value) -> Option<T>) -> Option<Vec<(String, T)>> {
    sequence(v, |pair| {
        Some((pair.get(0)?.as_str()?.to_owned(), f(pair.get(1)?)?))
    })
}
fn optional<T>(v: &Value, f: impl Fn(&Value) -> Option<T>) -> Option<Option<T>> {
    match v.get("case")?.as_str()? {
        "Some" => Some(Some(f(v.get("fields")?.get(0)?)?)),
        "None" => Some(None),
        _ => None,
    }
}
include!(concat!(env!("OUT_DIR"), "/schemas.rs"));

impl Eq for pkg_v1::EdgePolicy {}

impl pkg_v1::Compute {
    /// The profile of a package that declares none: each field's schema default.
    pub fn omitted() -> Self {
        let types = <pkg_v1::Package as Config>::schema().types();
        let hirsel_data::Body::Record(fields) =
            &types.iter().find(|t| t.name == "Compute").unwrap().body
        else {
            unreachable!()
        };
        let defaults = fields
            .iter()
            .map(|f| (f.name.clone(), f.default.clone().unwrap()))
            .collect();
        Self::project(&Value::Object(defaults)).unwrap()
    }
}

#[cfg(test)]
mod tests;

/// A built-in root that declares a validation hook, with its module's joined
/// schema source: what `hirsel builtin-rules` compiles into
/// `rules/<module>.<root>.witness`.
pub struct HookedRoot {
    pub module: &'static str,
    pub root: &'static str,
    pub source: String,
}

/// Every hooked built-in root, reading the schema sources under `schemas`
/// (this crate's `schemas` directory in a checkout).
pub fn hooked_roots(schemas: &std::path::Path) -> std::io::Result<Vec<HookedRoot>> {
    let mut hooked = Vec::new();
    for &(module, roots, with_grants) in rules::MODULES {
        let mut source = String::new();
        for part in rules::parts(module, with_grants) {
            source.push_str(&std::fs::read_to_string(schemas.join(part))?);
        }
        for &root in roots {
            let schema = Descriptor::lower(module, &source, root).map_err(|e| {
                std::io::Error::other(format!(
                    "{module}.{root}: {}",
                    e.render(None, source.as_bytes())
                ))
            })?;
            if schema.hooked().is_some() {
                hooked.push(HookedRoot {
                    module,
                    root,
                    source: source.clone(),
                });
            }
        }
    }
    Ok(hooked)
}

pub fn read_bounded(input: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    input
        .take(Limits::default().input_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The source inventory of the toolchain's std@1 package, in physical path order.
pub fn std_sources(root: &std::path::Path) -> std::io::Result<Vec<(String, String)>> {
    use std::io::{Error, ErrorKind};
    let path = root.join("hirsel.hcfg");
    let bytes = read_bounded(std::fs::File::open(&path)?)?;
    let manifest = pkg_v1::Package::structure(&bytes)
        .map_err(|report| Error::new(ErrorKind::InvalidData, report.render(Some(&path), &bytes)))?;
    if manifest.name != "std" || manifest.version != "1.0.0" || !manifest.dependencies.is_empty() {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "the std source inventory must describe the dependency-free std@1 package",
        ));
    }
    let mut sources = manifest.sources;
    sources.sort_unstable();
    for (file, module) in &sources {
        let path_part = |part: &str| {
            let mut bytes = part.bytes();
            bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
                && bytes.all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        };
        let module_part = |part: &str| {
            let mut bytes = part.bytes();
            bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        };
        if !file.ends_with(".hirsel")
            || file.starts_with("tests/")
            || !file.split('/').all(path_part)
            || !module.split('.').all(module_part)
        {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!(
                    "{}: invalid source mapping {file:?} to {module:?}",
                    path.display()
                ),
            ));
        }
    }
    Ok(sources)
}

/// Read a file against one pinned, built-in descriptor.
pub fn read_file<T: Config>(path: &std::path::Path) -> Result<T, Box<dyn std::error::Error>> {
    let bytes = read_bounded(std::fs::File::open(path)?)?;
    T::read(&bytes, Limits::default())
        .map_err(|report| std::io::Error::other(report.render(Some(path), &bytes)).into())
}

/// Export a checked document using only the descriptors chosen by the caller.
pub fn export(
    path: &std::path::Path,
    roots: &[&Descriptor],
    out: impl std::io::Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = read_bounded(std::fs::File::open(path)?)?;
    let document = hirsel_data::decode(&bytes, roots, Limits::default())
        .map_err(|report| std::io::Error::other(report.render(Some(path), &bytes)))?;
    write_projection(document, out)
}

/// [`export`] for the host bootstrap exporter, which discovers the build
/// graph before any toolchain exists: the structural read, no rules
/// ([`hirsel_data::structure`]).
pub fn export_structure(
    path: &std::path::Path,
    roots: &[&Descriptor],
    out: impl std::io::Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = read_bounded(std::fs::File::open(path)?)?;
    let document = hirsel_data::structure(&bytes, roots, Limits::default())
        .map_err(|report| std::io::Error::other(report.render(Some(path), &bytes)))?;
    write_projection(document, out)
}

fn write_projection(
    document: Document<'_>,
    mut out: impl std::io::Write,
) -> Result<(), Box<dyn std::error::Error>> {
    serde_json::to_writer(&mut out, &document.projection())?;
    out.write_all(b"\n")?;
    Ok(())
}

/// The package record's `min_hirsel`, `name` and `version`, read before schema
/// decoding from a `Package` or `Workspace` root (its `root_package`) of any
/// `pkg_v<n>` generation (packages.md MIN-3). Each is `None` unless it is a string
/// literal; the whole is `None` for a document that does not parse or another root.
pub fn pre_read_min_hirsel(bytes: &[u8]) -> Option<(bool, [Option<String>; 3])> {
    let (root, fields) = hirsel_data::pre_read_strings(
        bytes,
        "pkg_v",
        &[("Package", None), ("Workspace", Some("root_package"))],
        &["min_hirsel", "name", "version"],
    )?;
    Some((root == "Workspace", fields.try_into().ok()?))
}

/// Read only the member list, without decoding an incompatible root package.
pub fn project_workspace_members(bytes: &[u8]) -> Option<Vec<String>> {
    let (_, value, _) = hirsel_data::project_field(
        bytes,
        &[pkg_v1::Workspace::schema()],
        Some("members"),
        Limits::default(),
    )
    .ok()?;
    sequence(&value?, |row| Some(row.as_str()?.to_owned()))
}

/// Bootstrap projection, independent of package dependency and member decoding.
pub fn project_toolchain(
    bytes: &[u8],
    root_only: bool,
) -> Result<(bool, Option<pkg_v1::ToolchainPin>), Report> {
    let (root, value, _) = hirsel_data::project_field(
        bytes,
        &[
            pkg_v1::Package::schema(),
            pkg_v1::Workspace::schema(),
            pkg_v1::Stack::schema(),
        ],
        (!root_only).then_some("toolchain"),
        Limits::default(),
    )?;
    let pin = value.and_then(|v| {
        optional(&v, pkg_v1::ToolchainPin::project).expect("checked toolchain field")
    });
    Ok((root.root() == "Workspace", pin))
}

/// Replace only the projected field. Unrelated future fields stay byte-exact.
pub fn set_project_toolchain(bytes: &[u8], pin: &pkg_v1::ToolchainPin) -> Result<Vec<u8>, Report> {
    let roots = [
        pkg_v1::Package::schema(),
        pkg_v1::Workspace::schema(),
        pkg_v1::Stack::schema(),
    ];
    let (_, existing, span) =
        hirsel_data::project_field(bytes, &roots, Some("toolchain"), Limits::default())?;
    let value = format!(
        "Some(ToolchainPin(request: {}, release: {}, record_sha256: {}))",
        quote(&pin.request),
        quote(&pin.release),
        quote(&pin.record_sha256)
    );
    let text = if existing.is_some() {
        value
    } else {
        format!("toolchain: {value}, ")
    };
    let mut output = bytes.to_vec();
    output.splice(span.start as usize..span.end as usize, text.bytes());
    project_toolchain(&output, false)?;
    Ok(output)
}

pub mod user_config;
