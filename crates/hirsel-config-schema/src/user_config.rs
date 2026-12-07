//! Shared discovery and bounded decoding of Hirsel's private configuration.
use crate::{Config, Limits, user_v1};
use hirsel_data::{Body, Fields, Nominal, Shape};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

pub fn path() -> Option<PathBuf> {
    hirsel_dirs::config_home().map(|base| base.join("hirsel/config.hcfg"))
}

pub fn decode(input: impl io::Read) -> Result<user_v1::Config, String> {
    decode_with_path(input, None)
}

fn decode_with_path(
    input: impl io::Read,
    path: Option<&std::path::Path>,
) -> Result<user_v1::Config, String> {
    let bytes = crate::read_bounded(input).map_err(|e| match path {
        Some(path) => format!("{}: {e}", path.display()),
        None => e.to_string(),
    })?;
    user_v1::Config::read(&bytes, Limits::default()).map_err(|mut report| {
        let schema = user_v1::Config::schema();
        let types = schema.types();
        let root = Shape::Named(0);
        for issue in &mut report.issues {
            if issue.hint.is_some() {
                continue;
            }
            if issue.code == "data.root" {
                issue.hint = Some(format!(
                    "start the document with `{}.{}`",
                    schema.module(),
                    schema.root()
                ));
            } else if matches!(issue.code.as_str(), "data.scalar" | "data.structure")
                && let Some(shape) = field_shape(&root, &issue.path, types)
            {
                issue.hint = Some(shape_hint(shape, types));
            }
        }
        report.render(path, &bytes)
    })
}

fn field_shape<'a>(shape: &'a Shape, path: &[String], types: &'a [Nominal]) -> Option<&'a Shape> {
    let Some((name, rest)) = path.split_first() else {
        return Some(shape);
    };
    match shape {
        Shape::Option(item) | Shape::List(item) | Shape::Map(item) => {
            field_shape(item, path, types)
        }
        Shape::Named(index) => {
            let field = match &types[*index].body {
                Body::Record(fields) => fields.iter().find(|field| field.name == *name),
                Body::Sum(cases) => cases.iter().find_map(|case| match &case.fields {
                    Fields::Labelled(fields) => fields.iter().find(|field| field.name == *name),
                    Fields::Positional(_) => None,
                }),
            }?;
            field_shape(&field.shape, rest, types)
        }
        _ => None,
    }
}

fn type_name(shape: &Shape, types: &[Nominal]) -> String {
    match shape {
        Shape::Scalar(scalar) => scalar.name().into(),
        Shape::Unit => "()".into(),
        Shape::List(item) => format!("List[{}]", type_name(item, types)),
        Shape::Map(item) => format!("Map[{}]", type_name(item, types)),
        Shape::Option(item) => format!("Option[{}]", type_name(item, types)),
        Shape::Tuple(items) => format!("({})", type_names(items, types)),
        Shape::Named(index) => types[*index].name.clone(),
    }
}

fn type_names(shapes: &[Shape], types: &[Nominal]) -> String {
    shapes
        .iter()
        .map(|shape| type_name(shape, types))
        .collect::<Vec<_>>()
        .join(", ")
}

fn labelled(fields: &[hirsel_data::Field], types: &[Nominal]) -> String {
    fields
        .iter()
        .map(|field| format!("{}: {}", field.name, type_name(&field.shape, types)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn shape_hint(shape: &Shape, types: &[Nominal]) -> String {
    match shape {
        Shape::Option(item) => format!("use `None` or `Some({})`", type_name(item, types)),
        Shape::List(item) => format!(
            "{} for each entry in the list `[..., {}]`",
            shape_hint(item, types),
            type_name(item, types)
        ),
        Shape::Map(item) => format!("use `[(\"key\", {}), ...]`", type_name(item, types)),
        Shape::Named(index) => {
            let ty = &types[*index];
            match &ty.body {
                Body::Record(fields) => format!("use `{}({})`", ty.name, labelled(fields, types)),
                Body::Sum(cases) => {
                    let cases = cases
                        .iter()
                        .map(|case| match &case.fields {
                            Fields::Positional(items) if items.is_empty() => {
                                format!("`{}`", case.name)
                            }
                            Fields::Positional(items) => {
                                format!("`{}({})`", case.name, type_names(items, types))
                            }
                            Fields::Labelled(fields) => {
                                format!("`{}({})`", case.name, labelled(fields, types))
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" or ");
                    format!("use {cases}")
                }
            }
        }
        _ => format!("use a value of type `{}`", type_name(shape, types)),
    }
}

pub fn load() -> Result<Option<user_v1::Config>, String> {
    let Some(path) = path() else { return Ok(None) };
    match File::open(&path) {
        Ok(file) => decode_with_path(file, Some(&path)).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Hirsel's user cache. It names no directory to write in: every writer's
/// directory is a `CacheDir`, the one list `hirsel cache stats`, `gc` and
/// `clean` cover, so nothing under the cache escapes collection.
pub struct CacheRoot(PathBuf);

impl CacheRoot {
    pub fn get() -> io::Result<Self> {
        hirsel_dirs::cache_home()
            .map(|base| Self(base.join("hirsel")))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Hirsel's user cache needs an absolute XDG_CACHE_HOME or HOME",
                )
            })
    }
    /// Whether `path` lies inside the cache, as named or as resolved.
    pub fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.0)
            || self
                .0
                .canonicalize()
                .is_ok_and(|root| path.starts_with(root))
    }
}

impl std::fmt::Display for CacheRoot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.display().fmt(f)
    }
}

/// The directories Hirsel keeps in its user cache, each with its own
/// lifecycle in `hirsel cache stats`, `gc` and `clean`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheDir {
    /// The compiler's content store and its package images; `HIRSEL_CACHE_DIR`
    /// moves it.
    Store,
    /// Fetched package sources, which lockfiles pin, and each registry's
    /// verified state.
    Packages,
    /// Guest archives assembled from package sources, rebuilt on a miss.
    GuestArchives,
}

impl CacheDir {
    pub const ALL: [Self; 3] = [Self::Store, Self::Packages, Self::GuestArchives];

    /// The name `hirsel cache stats` reports it under.
    pub fn name(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Packages => "packages",
            Self::GuestArchives => "guest-archives",
        }
    }

    pub fn path(self) -> io::Result<PathBuf> {
        if self == Self::Store
            && let Some(path) = std::env::var_os("HIRSEL_CACHE_DIR")
        {
            return match PathBuf::from(path) {
                path if path.is_absolute() => Ok(path),
                _ => Err(io::Error::other("HIRSEL_CACHE_DIR must be absolute")),
            };
        }
        Ok(CacheRoot::get()?.0.join(self.name()))
    }
}

/// The compiler's store. A package store has its own verification and lifecycle.
pub fn compiler_store() -> io::Result<PathBuf> {
    CacheDir::Store.path()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_config_schema_mismatch_names_expected_shape() {
        let legacy = br#"user_v1.Config(
    routes: [],
    cache: Some(Remote(
        url: "https://depot.example",
        trusted: [],
        trusted_checkers: [],
        trusted_testers: ["old-tester-key"],
        verdict_epochs: [],
    )),
)
"#;
        let error = decode_with_path(
            &legacy[..],
            Some(Path::new("/home/alice/.config/hirsel/config.hcfg")),
        )
        .unwrap_err();
        assert!(
            error.contains("/home/alice/.config/hirsel/config.hcfg:7:27: cache.trusted_testers:"),
            "{error}"
        );
        assert!(
            error.contains("hint: use `Tester(key: String, tier: Tier)`"),
            "{error}"
        );
        let repaired = std::str::from_utf8(legacy).unwrap().replace(
            "\"old-tester-key\"",
            "Tester(key: \"old-tester-key\", tier: Sentinel)",
        );
        decode(repaired.as_bytes()).unwrap();
    }

    #[test]
    fn user_config_errors_show_line_column_and_migration_hint() {
        let legacy = br#"user_v1.Config(
    contexts: [],
    routes: [],
)
"#;
        let err = decode_with_path(
            &legacy[..],
            Some(std::path::Path::new(
                "/home/alice/.config/hirsel/config.hcfg",
            )),
        )
        .unwrap_err();
        assert!(
            err.contains("/home/alice/.config/hirsel/config.hcfg:2:5: unknown field `contexts`"),
            "{err}"
        );
        assert!(
            err.contains("operator contexts were removed from user_v1.Config"),
            "{err}"
        );
        assert!(err.contains("legal fields:"), "{err}");
        assert!(!err.contains("Invalid("), "{err}");
    }
}
