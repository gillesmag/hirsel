//! The lock file's canonical rows and codec.
use crate::origin::Origin;
use crate::package_content::{Id, Root};
use crate::package_manifest::{SourceLocation, name::Version};
use hirsel_config_schema::{Config, Limits, pkg_v1 as cfg};
use hirsel_data::quote;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};
use std::path::Path;

pub const NAME: &str = "hirsel.lock";
pub const FROZEN_FLAG: &str = "--frozen";
pub const TEST_NAME: &str = "hirsel.test.lock";
pub const LEGACY_TOML_REFUSAL: &str =
    "hirsel.lock uses the retired TOML format. Delete hirsel.lock and run `hirsel lock`.";

/// A request's package mode, with Cargo's meaning: `--locked` refuses a missing or stale lock and
/// writes none, `--offline` makes no network connection and fetches nothing into the package
/// store, and `--frozen` is exactly `--locked --offline`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Mode {
    pub locked: bool,
    pub offline: bool,
}

impl Mode {
    pub const UPDATE: Self = Self {
        locked: false,
        offline: false,
    };
    pub const FROZEN: Self = Self {
        locked: true,
        offline: true,
    };

    /// The mode a request's `--locked`, `--offline` and `--frozen` flags give, in any order and
    /// any number.
    pub fn of_flags(locked: bool, offline: bool, frozen: bool) -> Self {
        Self {
            locked: locked || frozen,
            offline: offline || frozen,
        }
    }

    /// The flag a lock refusal names: `--frozen` when the request is both locked and offline.
    pub fn flag(self) -> Option<&'static str> {
        match (self.locked, self.offline) {
            (true, true) => Some(FROZEN_FLAG),
            (true, false) => Some("--locked"),
            (false, _) => None,
        }
    }

    pub fn transport(self) -> crate::package_store::Transport {
        use crate::package_store::Transport;
        match self.offline {
            true => Transport::offline(),
            false => Transport::online(),
        }
    }

    pub fn require_workspace(self, input: &str) -> Result<(), String> {
        if let Some(flag) = self.flag() {
            return Err(format!("{flag} needs a workspace lock; {input} has none"));
        }
        Ok(())
    }
}

/// Closed origin of a published row in `hirsel.lock`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum LockSource {
    Via(Id),
    Registry(Origin),
    Store,
    Archive(String),
    Url(String),
    Git {
        url: String,
        rev: String,
        dir: Option<String>,
    },
}

impl From<&SourceLocation> for LockSource {
    fn from(source: &SourceLocation) -> Self {
        match source {
            SourceLocation::Archive(path) => Self::Archive(path.clone()),
            SourceLocation::Url(url) => Self::Url(url.clone()),
            SourceLocation::Registry(origin) => Self::Registry(origin.clone()),
            SourceLocation::Git(git) => Self::Git {
                url: git.url.clone(),
                rev: git.rev.clone(),
                dir: git.dir.clone(),
            },
        }
    }
}

impl fmt::Display for LockSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Via(id) => write!(f, "via:{id}"),
            Self::Registry(origin) => write!(f, "registry:{origin}"),
            Self::Store => f.write_str("store"),
            Self::Archive(path) => write!(f, "archive:{path}"),
            Self::Url(url) => write!(f, "url:{url}"),
            Self::Git { url, rev, dir } => match dir {
                Some(dir) => write!(f, "git:{url}#{rev}/{dir}"),
                None => write!(f, "git:{url}#{rev}"),
            },
        }
    }
}

/// A published library's edge whose recorded root differs from the resolved root.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct TestedOverride {
    pub edge: Id,
    pub root: Root,
}

impl fmt::Display for TestedOverride {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.edge, self.root)
    }
}

/// Exhaustive lock row kind eliminating cross-kind optional fields.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RowKind {
    Toolchain,
    Member {
        version: Version,
        dir: String,
        exact_root: Option<Root>,
    },
    Published {
        version: Version,
        root: Root,
        source: LockSource,
        tested: Vec<TestedOverride>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub kind: RowKind,
    pub edges: BTreeSet<Id>,
}

impl Row {
    pub fn version(&self) -> Option<&Version> {
        match &self.kind {
            RowKind::Toolchain => None,
            RowKind::Member { version, .. } | RowKind::Published { version, .. } => Some(version),
        }
    }

    pub fn root(&self) -> Option<Root> {
        match self.kind {
            RowKind::Toolchain => None,
            RowKind::Member { exact_root, .. } => exact_root,
            RowKind::Published { root, .. } => Some(root),
        }
    }

    pub fn is_toolchain(&self) -> bool {
        matches!(self.kind, RowKind::Toolchain)
    }

    pub fn is_member(&self) -> bool {
        matches!(self.kind, RowKind::Member { .. })
    }

    pub fn tested(&self) -> &[TestedOverride] {
        match &self.kind {
            RowKind::Published { tested, .. } => tested,
            RowKind::Toolchain | RowKind::Member { .. } => &[],
        }
    }

    pub fn source_display(&self) -> String {
        match &self.kind {
            RowKind::Toolchain => "toolchain".into(),
            RowKind::Member { dir, .. } => format!("member:{dir}"),
            RowKind::Published { source, .. } => source.to_string(),
        }
    }
}

pub type Rows = BTreeMap<Id, Row>;

fn list_text<T: ToString>(items: impl IntoIterator<Item = T>) -> String {
    let items: Vec<_> = items
        .into_iter()
        .map(|item| quote(&item.to_string()))
        .collect();
    format!("[{}]", items.join(", "))
}

fn encode_source(source: &LockSource) -> String {
    match source {
        LockSource::Via(id) => format!("Via({})", quote(&id.to_string())),
        LockSource::Registry(origin) => format!("Registry({})", quote(&origin.to_string())),
        LockSource::Store => "Store".to_owned(),
        LockSource::Archive(path) => format!("Archive({})", quote(path)),
        LockSource::Url(url) => format!("Url({})", quote(url)),
        LockSource::Git { url, rev, dir } => match dir {
            Some(dir) => format!(
                "Git(url: {}, rev: {}, dir: Some({}))",
                quote(url),
                quote(rev),
                quote(dir)
            ),
            None => format!("Git(url: {}, rev: {})", quote(url), quote(rev)),
        },
    }
}

pub fn encode(rows: &Rows) -> String {
    encode_named(rows, NAME)
}

pub fn encode_named(rows: &Rows, name: &'static str) -> String {
    let mut out = format!("// {name}: written by hirsel; do not edit.\n");
    if rows.is_empty() {
        out.push_str("pkg_v1.Lock(packages: [])\n");
        return out;
    }
    out.push_str("pkg_v1.Lock(\n    packages: [\n");
    for (id, row) in rows {
        writeln!(out, "        ({}, LockRow(", quote(&id.to_string())).unwrap();
        match &row.kind {
            RowKind::Toolchain => {
                writeln!(out, "            kind: Toolchain,").unwrap();
            }
            RowKind::Member {
                version,
                dir,
                exact_root,
            } => {
                writeln!(out, "            kind: Member(").unwrap();
                writeln!(
                    out,
                    "                version: {},",
                    quote(&version.to_string())
                )
                .unwrap();
                writeln!(out, "                dir: {},", quote(dir)).unwrap();
                if let Some(root) = exact_root {
                    writeln!(
                        out,
                        "                exact_root: Some({}),",
                        quote(&root.to_string())
                    )
                    .unwrap();
                }
                writeln!(out, "            ),").unwrap();
            }
            RowKind::Published {
                version,
                root,
                source,
                tested,
            } => {
                writeln!(out, "            kind: Published(").unwrap();
                writeln!(
                    out,
                    "                version: {},",
                    quote(&version.to_string())
                )
                .unwrap();
                writeln!(out, "                root: {},", quote(&root.to_string())).unwrap();
                writeln!(out, "                source: {},", encode_source(source)).unwrap();
                if !tested.is_empty() {
                    writeln!(out, "                tested: Some([").unwrap();
                    for item in tested {
                        writeln!(
                            out,
                            "                    TestedOverride(edge: {}, root: {}),",
                            quote(&item.edge.to_string()),
                            quote(&item.root.to_string())
                        )
                        .unwrap();
                    }
                    writeln!(out, "                ]),").unwrap();
                }
                writeln!(out, "            ),").unwrap();
            }
        }
        writeln!(out, "            edges: {},", list_text(&row.edges)).unwrap();
        writeln!(out, "        )),").unwrap();
    }
    out.push_str("    ],\n)\n");
    out
}

/// Detect retired TOML-formatted `hirsel.lock` content so callers can point the user directly
/// to `hirsel lock` to regenerate it in `.hcfg` format.
pub fn is_legacy_toml(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut saw_toml_comment = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            saw_toml_comment = true;
            continue;
        }
        if trimmed == "[[package]]" || trimmed == "[packages]" {
            return true;
        }
        if let Some(rest) = trimmed.strip_prefix("version")
            && let Some(rhs) = rest.trim_start().strip_prefix('=')
            && !rhs.trim().is_empty()
            && rhs.trim().bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
        return saw_toml_comment && trimmed.contains(" = ");
    }
    false
}

fn parse_id(text: &str) -> Result<Id, String> {
    let (name, major) = text
        .split_once('@')
        .ok_or_else(|| format!("invalid package identity {text:?}"))?;
    let major = major
        .parse()
        .map_err(|_| format!("invalid major version in {text:?}"))?;
    Ok(Id {
        name: name.to_owned(),
        major,
    })
}

fn parse_version(id: &Id, text: &str) -> Result<Version, String> {
    Version::parse(text).ok_or_else(|| format!("{id}: invalid version {text:?}"))
}

fn parse_root(id: &Id, text: &str) -> Result<Root, String> {
    Root::parse(text).ok_or_else(|| format!("{id}: invalid root {text:?}"))
}

fn parse_source(id: &Id, source: cfg::LockSource) -> Result<LockSource, String> {
    match source {
        cfg::LockSource::Via(binder) => Ok(LockSource::Via(parse_id(&binder)?)),
        cfg::LockSource::Registry(origin) => Ok(LockSource::Registry(
            Origin::parse(&origin).map_err(|e| format!("{id}: invalid registry origin: {e}"))?,
        )),
        cfg::LockSource::Store => Ok(LockSource::Store),
        cfg::LockSource::Archive(path) => Ok(LockSource::Archive(path)),
        cfg::LockSource::Url(url) => Ok(LockSource::Url(url)),
        cfg::LockSource::Git { url, rev, dir } => Ok(LockSource::Git { url, rev, dir }),
    }
}

/// Decode and validate a `.hcfg` `pkg_v1.Lock` document into typed rows.
pub fn parse_rows(bytes: &[u8]) -> Result<Rows, String> {
    if is_legacy_toml(bytes) {
        return Err(LEGACY_TOML_REFUSAL.to_owned());
    }
    hirsel_core_eval::validate::install();
    let lock = cfg::Lock::read(bytes, Limits::default())
        .map_err(|report| report.render(Some(Path::new(NAME)), bytes))?;
    let mut rows = BTreeMap::new();
    for (id_text, row) in lock.packages {
        let id = parse_id(&id_text)?;
        let edges = row
            .edges
            .iter()
            .map(|edge| parse_id(edge))
            .collect::<Result<_, _>>()?;
        let kind = match row.kind {
            cfg::LockRowKind::Toolchain => RowKind::Toolchain,
            cfg::LockRowKind::Member {
                version,
                dir,
                exact_root,
            } => RowKind::Member {
                version: parse_version(&id, &version)?,
                dir,
                exact_root: exact_root
                    .as_deref()
                    .map(|root| parse_root(&id, root))
                    .transpose()?,
            },
            cfg::LockRowKind::Published {
                version,
                root,
                source,
                tested,
            } => {
                let mut tested = tested
                    .unwrap_or_default()
                    .into_iter()
                    .map(|item| {
                        Ok(TestedOverride {
                            edge: parse_id(&item.edge)?,
                            root: parse_root(&id, &item.root)?,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                tested.sort_unstable_by(|a, b| a.edge.cmp(&b.edge));
                RowKind::Published {
                    version: parse_version(&id, &version)?,
                    root: parse_root(&id, &root)?,
                    source: parse_source(&id, source)?,
                    tested,
                }
            }
        };
        rows.insert(id, Row { kind, edges });
    }
    Ok(rows)
}

/// Each package a lock file pins to a content root, as `(id, root, source)`.
pub fn pinned_roots(bytes: &[u8]) -> Result<Vec<(Id, Root, String)>, String> {
    Ok(parse_rows(bytes)?
        .into_iter()
        .filter_map(|(id, row)| {
            let source = row.source_display();
            Some((id, row.root()?, source))
        })
        .collect())
}

/// The published content a lock pins, by root: every `RowKind::Published` row.
pub fn published_roots(bytes: &[u8]) -> Result<BTreeMap<Root, Id>, String> {
    Ok(parse_rows(bytes)?
        .into_iter()
        .filter_map(|(id, row)| match row.kind {
            RowKind::Published { root, .. } => Some((root, id)),
            RowKind::Toolchain | RowKind::Member { .. } => None,
        })
        .collect())
}

pub fn differences(old: &[u8], now: &Rows) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(old) = parse_rows(old) {
        let ids: BTreeSet<_> = old.keys().chain(now.keys()).collect();
        let version_text =
            |version: Option<&Version>| version.map_or_else(|| "none".into(), ToString::to_string);
        let root_text =
            |root: Option<Root>| root.map_or_else(|| "none".into(), |root| root.to_string());
        for id in ids {
            match (old.get(id), now.get(id)) {
                (None, Some(_)) => out.push(format!("  {id}: added")),
                (Some(_), None) => out.push(format!("  {id}: removed")),
                (Some(old), Some(new)) => {
                    if old.version() != new.version() {
                        out.push(format!(
                            "  {id}: version {} -> {}",
                            version_text(old.version()),
                            version_text(new.version())
                        ));
                    }
                    if old.root() != new.root() {
                        out.push(format!(
                            "  {id}: root {} -> {}",
                            root_text(old.root()),
                            root_text(new.root())
                        ));
                    }
                    let old_source = old.source_display();
                    let new_source = new.source_display();
                    if old_source != new_source {
                        out.push(format!("  {id}: source {old_source} -> {new_source}"));
                    }
                    if old.edges != new.edges {
                        out.push(format!(
                            "  {id}: edges {} -> {}",
                            list_text(&old.edges),
                            list_text(&new.edges)
                        ));
                    }
                    if old.tested() != new.tested() {
                        out.push(format!(
                            "  {id}: tested {} -> {}",
                            list_text(old.tested()),
                            list_text(new.tested())
                        ));
                    }
                }
                (None, None) => unreachable!(),
            }
        }
    }
    if out.is_empty() {
        out.push("  hirsel.lock is not in the form this hirsel writes".into());
    }
    out
}
