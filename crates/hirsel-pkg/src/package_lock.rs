use crate::fs::atomic_write;
use crate::origin::Origin;
use crate::package_content::{Id, Root};
use crate::package_files::{Captured, FileId, WalkError, open_directory, walk};
use crate::package_manifest::{
    SourceLocation, git_dir_rule, git_rev_rule, git_url_rule, name::Version,
};
use crate::package_resolve::Resolution;
use crate::package_workspace::{Workspace, archive_path};
use hirsel_config_schema::{Config, Limits, pkg_v1 as cfg};
use hirsel_data::quote;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};
use std::path::{Path, PathBuf};

pub const NAME: &str = "hirsel.lock";
pub const FROZEN_FLAG: &str = "--frozen";
const HEADER: &str = "// hirsel.lock: written by hirsel; do not edit.\n";
pub const LEGACY_TOML_REFUSAL: &str = "hirsel.lock uses the retired TOML format; run `hirsel lock` to regenerate hirsel.lock in .hcfg format";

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

fn std_row(rows: &mut Rows) {
    let toolchain = Id {
        name: "std".into(),
        major: 1,
    };
    if rows.values().any(|row| row.edges.contains(&toolchain)) {
        rows.insert(
            toolchain,
            Row {
                kind: RowKind::Toolchain,
                edges: BTreeSet::new(),
            },
        );
    }
}

pub fn make_rows(resolution: &Resolution) -> Rows {
    let mut rows = BTreeMap::new();
    let exact: BTreeSet<_> = resolution
        .workspace
        .members
        .values()
        .flat_map(|member| {
            member.edges.iter().filter_map(|(id, edge)| {
                matches!(edge, crate::package_workspace::Edge::Published(_, _)).then_some(id)
            })
        })
        .chain(resolution.libraries.values().flat_map(|library| {
            library
                .content
                .bindings
                .values()
                .filter_map(|(id, binding)| {
                    matches!(binding, crate::package_content::Binding::Exact(_)).then_some(id)
                })
        }))
        .collect();
    for (id, member) in &resolution.workspace.members {
        let dir = if member.directory.as_os_str().is_empty() {
            "."
        } else {
            member.directory.to_str().unwrap()
        };
        rows.insert(
            id.clone(),
            Row {
                kind: RowKind::Member {
                    version: member.package.version.clone(),
                    dir: dir.to_owned(),
                    exact_root: resolution
                        .published
                        .get(id)
                        .copied()
                        .filter(|_| exact.contains(id)),
                },
                edges: member.edges.keys().cloned().collect(),
            },
        );
    }
    for (id, root) in &resolution.published {
        if rows.contains_key(id) {
            continue;
        }
        let content = &resolution.libraries[root].content;
        let edges = content.edges();
        let tested = edges
            .iter()
            .filter_map(|(edge, recorded)| {
                let recorded = (*recorded)?;
                (resolution.published.get(edge) != Some(&recorded)).then(|| TestedOverride {
                    edge: edge.clone(),
                    root: recorded,
                })
            })
            .collect();
        rows.insert(
            id.clone(),
            Row {
                kind: RowKind::Published {
                    version: content.version.clone(),
                    root: *root,
                    source: resolution.source(*root),
                    tested,
                },
                edges: edges.into_keys().collect(),
            },
        );
    }
    for id in &resolution.toolchain {
        rows.insert(
            id.clone(),
            Row {
                kind: RowKind::Toolchain,
                edges: crate::package_content::toolchain_bindings(id)
                    .expect("a resolved toolchain package is supplied")
                    .into_keys()
                    .collect(),
            },
        );
    }
    std_row(&mut rows);
    rows
}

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
    let mut out = String::from(HEADER);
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

/// The lock of a fresh `local/app` binding `dependencies`, each a toolchain package: the rows
/// `make_rows` derives for it, with the published packages the toolchain pins read from the
/// toolchain's vendored store.
pub fn scaffold(dependencies: &[&str]) -> String {
    use crate::package_content::{toolchain_bindings, toolchain_supply};
    let edges: BTreeSet<_> = dependencies
        .iter()
        .map(|&name| Id {
            name: name.into(),
            major: 1,
        })
        .collect();
    let (toolchain, libraries) = toolchain_supply(edges.iter().cloned().collect())
        .expect("the toolchain build checked its vendored store");
    let mut rows = BTreeMap::from([(
        Id {
            name: "local/app".into(),
            major: 1,
        },
        Row {
            kind: RowKind::Member {
                version: Version::parse("1.0.0").unwrap(),
                dir: ".".into(),
                exact_root: None,
            },
            edges,
        },
    )]);
    let published: BTreeMap<_, _> = libraries
        .iter()
        .map(|(root, library)| (library.content.id.clone(), *root))
        .collect();
    for (id, root) in &published {
        let content = &libraries[root].content;
        let edges = content.edges();
        let tested = edges
            .iter()
            .filter_map(|(edge, recorded)| {
                let recorded = (*recorded)?;
                (published.get(edge) != Some(&recorded)).then(|| TestedOverride {
                    edge: edge.clone(),
                    root: recorded,
                })
            })
            .collect();
        let binder = crate::package_resolve::via(&libraries, &toolchain, *root)
            .expect("a vendored package is pinned or bound");
        rows.insert(
            id.clone(),
            Row {
                kind: RowKind::Published {
                    version: content.version.clone(),
                    root: *root,
                    source: LockSource::Via(binder.clone()),
                    tested,
                },
                edges: edges.into_keys().collect(),
            },
        );
    }
    for id in toolchain {
        let edges = toolchain_bindings(&id).unwrap().into_keys().collect();
        rows.insert(
            id,
            Row {
                kind: RowKind::Toolchain,
                edges,
            },
        );
    }
    std_row(&mut rows);
    encode(&rows)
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
    if !crate::package_manifest::name::any(name) || name == "core" {
        return Err(format!("invalid package name {name:?}"));
    }
    let major = major
        .parse()
        .map_err(|_| format!("invalid major version in {text:?}"))?;
    Ok(Id {
        name: name.to_owned(),
        major,
    })
}

fn parse_version(id: &Id, text: &str) -> Result<Version, String> {
    let version = Version::parse(text).ok_or_else(|| format!("{id}: invalid version {text:?}"))?;
    if version.major != id.major {
        return Err(format!(
            "{id}: version {version} does not match major {}",
            id.major
        ));
    }
    Ok(version)
}

fn check_normalized_relative_path(label: &str, path: &str) -> Result<(), String> {
    if path.is_empty() || archive_path(Path::new(""), path).as_deref() != Some(path) {
        return Err(format!(
            "{label}: {path:?} is not a normalized relative path"
        ));
    }
    Ok(())
}

fn parse_source(id: &Id, source: cfg::LockSource) -> Result<LockSource, String> {
    match source {
        cfg::LockSource::Via(binder) => Ok(LockSource::Via(parse_id(&binder)?)),
        cfg::LockSource::Registry(origin) => Ok(LockSource::Registry(
            Origin::parse(&origin).map_err(|e| format!("{id}: invalid registry origin: {e}"))?,
        )),
        cfg::LockSource::Store => Ok(LockSource::Store),
        cfg::LockSource::Archive(path) => {
            check_normalized_relative_path(&format!("{id}: archive"), &path)?;
            Ok(LockSource::Archive(path))
        }
        cfg::LockSource::Url(url) => {
            if !url.starts_with("https://") {
                return Err(format!("{id}: url {url:?} is not an https:// URL"));
            }
            Ok(LockSource::Url(url))
        }
        cfg::LockSource::Git { url, rev, dir } => {
            git_url_rule(&url).map_err(|e| format!("{id}: git url: {e}"))?;
            if !git_rev_rule(&rev) {
                return Err(format!("{id}: invalid git rev {rev:?}"));
            }
            if let Some(dir) = &dir {
                git_dir_rule(dir).map_err(|e| format!("{id}: git dir {dir:?}: {e}"))?;
            }
            Ok(LockSource::Git { url, rev, dir })
        }
    }
}

/// Decode and validate a `.hcfg` `pkg_v1.Lock` document into typed rows.
pub fn parse_rows(bytes: &[u8]) -> Result<Rows, String> {
    if is_legacy_toml(bytes) {
        return Err(LEGACY_TOML_REFUSAL.to_owned());
    }
    let lock = cfg::Lock::read(bytes, Limits::default())
        .map_err(|report| report.render(Some(Path::new(NAME)), bytes))?;
    let mut rows = BTreeMap::new();
    for (id_text, row) in lock.packages {
        let id = parse_id(&id_text)?;
        let mut edges = BTreeSet::new();
        for edge_text in row.edges {
            let edge = parse_id(&edge_text)?;
            if !edges.insert(edge.clone()) {
                return Err(format!("{id}: duplicate edge {edge}"));
            }
        }
        let kind = match row.kind {
            cfg::LockRowKind::Toolchain => {
                if !crate::package_manifest::name::identifier(&id.name) {
                    return Err(format!("{id}: toolchain row must have a bare package name"));
                }
                RowKind::Toolchain
            }
            cfg::LockRowKind::Member {
                version,
                dir,
                exact_root,
            } => {
                let version = parse_version(&id, &version)?;
                if dir != "." {
                    check_normalized_relative_path(&format!("{id}: member dir"), &dir)?;
                }
                let exact_root = match exact_root {
                    Some(text) => Some(
                        Root::parse(&text)
                            .ok_or_else(|| format!("{id}: invalid exact_root {text:?}"))?,
                    ),
                    None => None,
                };
                RowKind::Member {
                    version,
                    dir,
                    exact_root,
                }
            }
            cfg::LockRowKind::Published {
                version,
                root,
                source,
                tested,
            } => {
                if !crate::package_manifest::name::scoped(&id.name) {
                    return Err(format!(
                        "{id}: published row must have a scoped package name"
                    ));
                }
                let version = parse_version(&id, &version)?;
                let root =
                    Root::parse(&root).ok_or_else(|| format!("{id}: invalid root {root:?}"))?;
                let source = parse_source(&id, source)?;
                let tested = match tested {
                    None => Vec::new(),
                    Some(list) if list.is_empty() => {
                        return Err(format!("{id}: tested list must be omitted when empty"));
                    }
                    Some(list) => {
                        let mut seen = BTreeMap::new();
                        for item in list {
                            let edge = parse_id(&item.edge)?;
                            let recorded = Root::parse(&item.root).ok_or_else(|| {
                                format!("{id}: invalid tested root {:?}", item.root)
                            })?;
                            if seen.insert(edge.clone(), recorded).is_some() {
                                return Err(format!("{id}: duplicate tested override for {edge}"));
                            }
                        }
                        seen.into_iter()
                            .map(|(edge, root)| TestedOverride { edge, root })
                            .collect()
                    }
                };
                RowKind::Published {
                    version,
                    root,
                    source,
                    tested,
                }
            }
        };
        if rows.insert(id.clone(), Row { kind, edges }).is_some() {
            return Err(format!("duplicate lock entry for {id}"));
        }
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

fn differences(old: &[u8], now: &Rows) -> Vec<String> {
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

pub struct Lock {
    pending: Option<(String, String)>,
    identity: Option<FileId>,
}

impl Lock {
    pub fn compare(resolution: &Resolution, mode: Mode) -> Result<Self, String> {
        let captured = Self::capture(&resolution.workspace)?;
        Self::compare_captured(resolution, mode, captured.as_ref())
    }

    pub fn capture(workspace: &Workspace) -> Result<Option<Captured>, String> {
        match walk(&workspace.root, Path::new(NAME))
            .and_then(|object| object.read(crate::package_content::ARCHIVE_LIMIT))
        {
            Ok(captured) => Ok(Some(captured)),
            Err(WalkError::Missing) => Ok(None),
            Err(error) => Err(format!(
                "{NAME}: {}",
                error.explain("workspace", "a regular file")
            )),
        }
    }

    pub fn unchanged(captured: Option<&Captured>) -> Self {
        Self {
            pending: None,
            identity: captured.map(|lock| lock.identity),
        }
    }

    pub fn compare_captured(
        resolution: &Resolution,
        mode: Mode,
        captured: Option<&Captured>,
    ) -> Result<Self, String> {
        let rows = make_rows(resolution);
        let derived = encode(&rows);
        let identity = captured.map(|lock| lock.identity);
        let pending = match captured {
            Some(prior) if prior.bytes.as_ref() == derived.as_bytes() => None,
            Some(prior) if is_legacy_toml(&prior.bytes) => {
                if let Some(flag) = mode.flag() {
                    return Err(format!(
                        "{NAME} uses the retired TOML format (refused under {flag}); run `hirsel lock` to regenerate {NAME} in .hcfg format"
                    ));
                }
                Some((
                    derived,
                    format!(
                        "updated {NAME}:\n  {NAME} uses the retired TOML format; regenerated in .hcfg format"
                    ),
                ))
            }
            Some(prior) => {
                let changes = differences(&prior.bytes, &rows).join("\n");
                if let Some(flag) = mode.flag() {
                    return Err(format!("{NAME} is stale under {flag}:\n{changes}"));
                }
                Some((derived, format!("updated {NAME}:\n{changes}")))
            }
            None => {
                if let Some(flag) = mode.flag() {
                    return Err(format!("{NAME} is missing under {flag}; run hirsel lock"));
                }
                Some((derived, format!("created {NAME}")))
            }
        };
        Ok(Self { pending, identity })
    }

    pub fn pending(&self) -> Option<(&str, &str)> {
        self.pending
            .as_ref()
            .map(|(text, message)| (text.as_str(), message.as_str()))
    }

    pub fn commit(self, workspace: &Workspace) -> std::io::Result<()> {
        if let Some((text, message)) = self.pending {
            let directory = hirsel_host_tools::fd_path(&workspace.root)?;
            atomic_write(&directory.join(NAME), text.as_bytes())?;
            eprintln!("hirsel: {message}");
        }
        Ok(())
    }

    fn aliases(
        &self,
        workspace: &Workspace,
        name: &std::ffi::OsStr,
        parent: FileId,
        identity: Option<FileId>,
    ) -> bool {
        (self.identity.is_some() && self.identity == identity)
            || (name == NAME
                && workspace
                    .root
                    .metadata()
                    .is_ok_and(|root| FileId::of(&root) == parent))
    }
}

pub struct PackOutput {
    directory: std::fs::File,
    name: std::ffi::OsString,
}

impl PackOutput {
    fn path(&self) -> std::io::Result<PathBuf> {
        Ok(hirsel_host_tools::fd_path(&self.directory)?.join(&self.name))
    }

    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        atomic_write(&self.path()?, bytes)
    }

    pub fn stage(
        resolution: &Resolution,
        archive: &crate::package_content::PackageArchive,
        lock: &Lock,
        out: &Path,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let parent = out
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = out
            .file_name()
            .ok_or("--output needs a file name")?
            .to_owned();
        let directory = open_directory(parent)?;
        let parent = FileId::of(&directory.metadata()?);
        let output = Self { directory, name };
        let identity = output.path()?.metadata().ok().map(|meta| FileId::of(&meta));
        let store = &resolution.store;
        let existing_store_alias = identity
            .map(|id| store.identities_include(id))
            .transpose()?
            .unwrap_or(false);
        let new_store_alias = store.output_alias(parent, &output.name, archive);
        if identity.is_some_and(|id| resolution.workspace.input_alias(id))
            || lock.aliases(&resolution.workspace, &output.name, parent, identity)
            || existing_store_alias
            || new_store_alias
        {
            return Err(format!("--output {} is an input of this command", out.display()).into());
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests;
