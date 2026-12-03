use crate::fs::atomic_write;
use crate::package_content::{Id, Root};
use crate::package_files::{Captured, FileId, WalkError, open_directory, walk};
use crate::package_resolve::Resolution;
use crate::package_workspace::Workspace;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub const NAME: &str = "hirsel.lock";
pub const FROZEN_FLAG: &str = "--frozen";
const PREFIX: &str = "# hirsel.lock: written by hirsel; do not edit.\nversion = 2\n";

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

#[derive(Eq, PartialEq)]
pub struct Row {
    /// None on a toolchain row.
    pub version: Option<String>,
    pub root: Option<Root>,
    pub source: String,
    pub edges: Vec<Id>,
    /// `<name@major> <tested root>` for each edge whose recorded root is not the resolved one.
    pub tested: Vec<String>,
}

type Rows = BTreeMap<Id, Row>;

fn std_row(rows: &mut Rows) {
    let toolchain = Id {
        name: "std".into(),
        major: 1,
    };
    if rows.values().any(|row| row.edges.contains(&toolchain)) {
        rows.insert(
            toolchain,
            Row {
                version: None,
                root: None,
                source: "toolchain".into(),
                edges: Vec::new(),
                tested: Vec::new(),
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
                version: Some(member.package.version.to_string()),
                root: resolution
                    .published
                    .get(id)
                    .copied()
                    .filter(|_| exact.contains(id)),
                source: format!("member:{dir}"),
                edges: member.edges.keys().cloned().collect(),
                tested: Vec::new(),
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
            .filter_map(|(id, recorded)| {
                let recorded = (*recorded)?;
                (resolution.published.get(id) != Some(&recorded))
                    .then(|| format!("{id} {recorded}"))
            })
            .collect();
        rows.insert(
            id.clone(),
            Row {
                version: Some(content.version.to_string()),
                root: Some(*root),
                source: resolution.source(*root),
                edges: edges.into_keys().collect(),
                tested,
            },
        );
    }
    for id in &resolution.toolchain {
        rows.insert(
            id.clone(),
            Row {
                version: None,
                root: None,
                source: "toolchain".into(),
                edges: crate::package_content::toolchain_bindings(id)
                    .expect("a resolved toolchain package is supplied")
                    .into_keys()
                    .collect(),
                tested: Vec::new(),
            },
        );
    }
    std_row(&mut rows);
    rows
}

fn string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0}'..='\u{1f}' | '\u{7f}' => write!(out, "\\u{:04X}", u32::from(ch)).unwrap(),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn list_text<T: ToString>(items: &[T]) -> String {
    let items: Vec<_> = items.iter().map(|item| string(&item.to_string())).collect();
    format!("[{}]", items.join(", "))
}

fn encode(rows: &Rows) -> String {
    let mut bytes = PREFIX.to_owned();
    for (id, row) in rows {
        writeln!(bytes, "\n[[package]]\nid = {}", string(&id.to_string())).unwrap();
        if let Some(version) = &row.version {
            writeln!(bytes, "version = {}", string(version)).unwrap();
        }
        if let Some(root) = row.root {
            writeln!(bytes, "root = {}", string(&root.to_string())).unwrap();
        }
        writeln!(
            bytes,
            "source = {}\nedges = {}",
            string(&row.source),
            list_text(&row.edges)
        )
        .unwrap();
        if !row.tested.is_empty() {
            writeln!(bytes, "tested = {}", list_text(&row.tested)).unwrap();
        }
    }
    bytes
}

/// The lock of a fresh `local/app` binding `dependencies`, each a toolchain package: the rows
/// `make_rows` derives for it, with the published packages the toolchain pins read from the
/// toolchain's vendored store.
pub fn scaffold(dependencies: &[&str]) -> String {
    use crate::package_content::{toolchain_bindings, toolchain_supply};
    let edges: Vec<_> = dependencies
        .iter()
        .map(|&name| Id {
            name: name.into(),
            major: 1,
        })
        .collect();
    let (toolchain, libraries) =
        toolchain_supply(edges.clone()).expect("the toolchain build checked its vendored store");
    let mut rows = BTreeMap::from([(
        Id {
            name: "local/app".into(),
            major: 1,
        },
        Row {
            version: Some("1.0.0".into()),
            root: None,
            source: "member:.".into(),
            edges,
            tested: Vec::new(),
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
            .filter_map(|(id, recorded)| {
                let recorded = (*recorded)?;
                (published.get(id) != Some(&recorded)).then(|| format!("{id} {recorded}"))
            })
            .collect();
        let binder = crate::package_resolve::via(&libraries, &toolchain, *root)
            .expect("a vendored package is pinned or bound");
        rows.insert(
            id.clone(),
            Row {
                version: Some(content.version.to_string()),
                root: Some(*root),
                source: format!("via:{binder}"),
                edges: edges.into_keys().collect(),
                tested,
            },
        );
    }
    for id in toolchain {
        let edges = toolchain_bindings(&id).unwrap().into_keys().collect();
        rows.insert(
            id,
            Row {
                version: None,
                root: None,
                source: "toolchain".into(),
                edges,
                tested: Vec::new(),
            },
        );
    }
    std_row(&mut rows);
    encode(&rows)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldLock {
    version: u32,
    #[serde(default)]
    package: Vec<OldRow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OldRow {
    id: String,
    version: Option<String>,
    root: Option<String>,
    source: String,
    edges: Vec<String>,
    tested: Option<Vec<String>>,
}

fn id(text: &str) -> Option<Id> {
    let (name, major) = text.split_once('@')?;
    if !crate::package_manifest::name::any(name) || name == "core" {
        return None;
    }
    Some(Id {
        name: name.to_owned(),
        major: major.parse().ok()?,
    })
}

pub fn old_rows(bytes: &[u8]) -> Option<Rows> {
    let old = toml::from_str::<OldLock>(std::str::from_utf8(bytes).ok()?).ok()?;
    if old.version != 2 {
        return None;
    }
    let mut rows = BTreeMap::new();
    for row in old.package {
        let id = id(&row.id)?;
        let root = match row.root {
            Some(root) => Some(Root::parse(&root)?),
            None => None,
        };
        let edges = row
            .edges
            .iter()
            .map(|edge| self::id(edge))
            .collect::<Option<Vec<_>>>()?;
        if row.source.strip_prefix("registry:").is_some_and(|origin| {
            crate::origin::Origin::parse(origin).is_err()
                || !crate::package_manifest::name::scoped(&id.name)
                || root.is_none()
        }) || row.tested.as_ref().is_some_and(Vec::is_empty)
            || row.version.as_deref().is_some_and(|version| {
                crate::package_manifest::name::Version::parse(version).is_none()
            })
        {
            return None;
        }
        if rows
            .insert(
                id,
                Row {
                    version: row.version,
                    root,
                    source: row.source,
                    edges,
                    tested: row.tested.unwrap_or_default(),
                },
            )
            .is_some()
        {
            return None;
        }
    }
    Some(rows)
}

/// Each package a lock file pins to a content root, as `(id, root, source)`; `None` when
/// the bytes are no version 2 lock.
pub fn pinned_roots(bytes: &[u8]) -> Option<Vec<(String, Root, String)>> {
    Some(
        old_rows(bytes)?
            .into_iter()
            .filter_map(|(id, row)| Some((id.to_string(), row.root?, row.source)))
            .collect(),
    )
}

/// The published content a lock pins, by root: every rooted row a workspace member does
/// not supply. `None` when the bytes are no version 2 lock.
pub fn published_roots(bytes: &[u8]) -> Option<BTreeMap<Root, Id>> {
    Some(
        old_rows(bytes)?
            .into_iter()
            .filter(|(_, row)| !row.source.starts_with("member:"))
            .filter_map(|(id, row)| Some((row.root?, id)))
            .collect(),
    )
}

fn differences(old: &[u8], now: &Rows) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(old) = old_rows(old) {
        let ids: BTreeSet<_> = old.keys().chain(now.keys()).collect();
        let root_text =
            |root: Option<Root>| root.map_or_else(|| "none".into(), |root| root.to_string());
        for id in ids {
            match (old.get(id), now.get(id)) {
                (None, Some(_)) => out.push(format!("  {id}: added")),
                (Some(_), None) => out.push(format!("  {id}: removed")),
                (Some(old), Some(new)) => {
                    if old.version != new.version {
                        let text = |version: &Option<String>| {
                            version.clone().unwrap_or_else(|| "none".into())
                        };
                        out.push(format!(
                            "  {id}: version {} -> {}",
                            text(&old.version),
                            text(&new.version)
                        ));
                    }
                    if old.root != new.root {
                        out.push(format!(
                            "  {id}: root {} -> {}",
                            root_text(old.root),
                            root_text(new.root)
                        ));
                    }
                    if old.source != new.source {
                        out.push(format!("  {id}: source {} -> {}", old.source, new.source));
                    }
                    if old.edges != new.edges {
                        out.push(format!(
                            "  {id}: edges {} -> {}",
                            list_text(&old.edges),
                            list_text(&new.edges)
                        ));
                    }
                    if old.tested != new.tested {
                        out.push(format!(
                            "  {id}: tested {} -> {}",
                            list_text(&old.tested),
                            list_text(&new.tested)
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
