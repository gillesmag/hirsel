//! Prepare a generated vector package using only checked source intervals.
use crate::{Config, Edit, Limits, PathPart, pkg_v1, quote, read_bounded};
use PathPart::{Field, Index, Key};
use hirsel_data::decode;
use std::{error::Error, fs::File, path::Path};

type Failure = Box<dyn Error>;

fn apply(source: &mut String, edit: Option<Edit>) {
    if let Some(edit) = edit {
        source.replace_range(
            edit.span.start as usize..edit.span.end as usize,
            &edit.replacement,
        );
    }
}

/// Compose a checked test manifest for a generated fixture directory.
pub fn compose(package: &Path, vector: &Path, directory: &Path) -> Result<String, Failure> {
    let directory = directory
        .to_str()
        .filter(|_| directory.is_absolute())
        .ok_or("expected an absolute vector directory")?;
    let base = String::from_utf8(read_bounded(File::open(package)?)?)?;
    let spec = String::from_utf8(read_bounded(File::open(vector)?)?)?;
    compose_fragment(base, spec, Some(directory), None)
}

/// Compose a projection in the source workspace, keeping its logical grants.
pub fn compose_static(
    package: &[u8],
    vector: &[u8],
    source_path: impl Fn(&str) -> String,
) -> Result<String, Failure> {
    compose_fragment(
        std::str::from_utf8(package)?.to_owned(),
        std::str::from_utf8(vector)?.to_owned(),
        None,
        Some(&source_path),
    )
}

fn compose_fragment(
    mut base: String,
    mut spec: String,
    directory: Option<&str>,
    source_path: Option<&dyn Fn(&str) -> String>,
) -> Result<String, Failure> {
    let limits = Limits::default();
    let schemas = [pkg_v1::VectorTests::schema()];
    let checked = pkg_v1::VectorTests::read(spec.as_bytes(), limits)?;
    for (i, grant) in checked.tests.grants.iter().enumerate() {
        let Some(directory) = directory else { break };
        if let pkg_v1::Grant::Dir(path) | pkg_v1::Grant::ReadOnlyDir(path) = grant {
            if Some(path.as_str()) != Path::new(directory).file_name().and_then(|n| n.to_str()) {
                return Err(format!("unexpected vector directory {path:?}").into());
            }
            let doc = decode(spec.as_bytes(), &schemas, limits)?;
            let at = [
                Field("tests".into()),
                Field("grants".into()),
                Index(i),
                Index(0),
            ];
            apply(&mut spec, doc.replace(&at, &quote(directory), limits)?);
        }
    }
    if let Some(source_path) = source_path {
        let doc = decode(spec.as_bytes(), &schemas, limits)?;
        let sources = checked
            .tests
            .sources
            .iter()
            .map(|(source, module)| format!("({}, {})", quote(&source_path(source)), quote(module)))
            .collect::<Vec<_>>()
            .join(", ");
        let at = [Field("tests".into()), Field("sources".into())];
        apply(
            &mut spec,
            doc.replace(&at, &format!("[{sources}]"), limits)?,
        );
    }
    let doc = decode(spec.as_bytes(), &schemas, limits)?;
    let base_schema = [pkg_v1::Package::schema()];
    let tests = doc
        .literal(&[Field("tests".into())])
        .ok_or("missing vector tests")?;
    // The generated package substitutes its vector suite for the original
    // suite, including any comments belonging to the old suite.
    let original = decode(base.as_bytes(), &base_schema, limits)?;
    let field = Field("tests".into());
    if let Some(span) = original.literal_span(std::slice::from_ref(&field)) {
        base.replace_range(
            span.start as usize..span.end as usize,
            &format!("Some({tests})"),
        );
    } else {
        apply(
            &mut base,
            original.insert(&[], field, &format!("Some({tests})"), limits)?,
        );
    }
    for (alias, _) in checked.dependencies {
        let parent = [Field("dependencies".into())];
        let key = Key(alias);
        let path = [parent[0].clone(), key.clone()];
        let original = decode(base.as_bytes(), &base_schema, limits)?;
        if original.at(&path).is_some_and(|v| Some(v) != doc.at(&path)) {
            return Err("vector dependency conflicts with the package".into());
        }
        let literal = doc.literal(&path).ok_or("missing vector dependency")?;
        apply(&mut base, original.insert(&parent, key, literal, limits)?);
    }
    decode(base.as_bytes(), &base_schema, limits)?;
    Ok(base)
}
