//! Versioned toolchain-owned data schemas and their generated Rust projections.
pub use hirsel_data::Report;
pub mod launch;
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

pub fn read_bounded(input: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    input
        .take(Limits::default().input_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Read a file against one pinned, built-in descriptor.
pub fn read_file<T: Config>(path: &std::path::Path) -> Result<T, Box<dyn std::error::Error>> {
    let bytes = read_bounded(std::fs::File::open(path)?)?;
    Ok(T::read(&bytes, Limits::default())?)
}

/// Export a checked document using only the descriptors chosen by the caller.
pub fn export(
    path: &std::path::Path,
    roots: &[&Descriptor],
    mut out: impl std::io::Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = read_bounded(std::fs::File::open(path)?)?;
    let document = hirsel_data::decode(&bytes, roots, Limits::default())?;
    serde_json::to_writer(&mut out, &document.projection())?;
    out.write_all(b"\n")?;
    Ok(())
}

pub fn package_document(
    bytes: &[u8],
    is_workspace: &mut bool,
) -> Result<Document<'static>, Report> {
    hirsel_data::decode_with_root(
        bytes,
        &[pkg_v1::Package::schema(), pkg_v1::Workspace::schema()],
        Limits {
            diagnostics: Limits::default().collection,
            ..Limits::default()
        },
        &mut |s| *is_workspace = s.root() == "Workspace",
    )
}

/// The package record's `min_hirsel`, `name` and `version`, read before schema
/// decoding from a `Package` or `Workspace` root (its `root_package`) of any
/// `pkg_v<n>` generation (packages.md MIN-3). Each is `None` unless it is a string
/// literal; the whole is `None` for a document that does not parse or another root.
pub fn pre_read_min_hirsel(bytes: &[u8]) -> Option<[Option<String>; 3]> {
    let [minimum, name, version] = hirsel_data::pre_read_strings(
        bytes,
        "pkg_v",
        &[("Package", None), ("Workspace", Some("root_package"))],
        &["min_hirsel", "name", "version"],
    )?
    .try_into()
    .ok()?;
    Some([minimum, name, version])
}

/// Bootstrap projection, independent of package dependency and member decoding.
pub fn project_toolchain(
    bytes: &[u8],
    root_only: bool,
) -> Result<(bool, Option<pkg_v1::ToolchainPin>), Report> {
    let (root, value, _) = hirsel_data::project_field(
        bytes,
        &[pkg_v1::Package::schema(), pkg_v1::Workspace::schema()],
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
    let roots = [pkg_v1::Package::schema(), pkg_v1::Workspace::schema()];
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
