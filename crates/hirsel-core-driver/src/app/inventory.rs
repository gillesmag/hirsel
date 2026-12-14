use super::{Capture, Fact, File, Kind, Protocol};
use hirsel_config_schema::{
    Config, Limits,
    pkg_v1::{self as cfg, Grant},
};
use hirsel_core_ids::ContentHash;
use hirsel_core_net::{AddressDirection, GrantRule};
use hirsel_pkg::{
    package_content::{Id, Root},
    package_dir::{grants, path_rule},
    package_files::walk,
    package_workspace::Edge,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) fn digest(bytes: &[u8]) -> String {
    ContentHash::of_bytes(bytes).to_string()
}

pub(super) fn identity(domain: &str, value: &impl serde::Serialize) -> String {
    ContentHash::of_parts(
        domain,
        [serde_json::to_vec(value)
            .expect("serializable app facts")
            .as_slice()],
    )
    .to_string()
}

/// A manifest grant as `requested_grants` and an `app.grants` ceiling spell it.
pub fn grant_text(g: &Grant) -> String {
    match g {
        Grant::Secret {
            parameter,
            source,
            policy,
        } => {
            let name = match source {
                cfg::Binding::Sealed(name) => name.as_str(),
                _ => "[redacted]",
            };
            format!("Secret {parameter} {name} {policy}")
        }
        Grant::Cred {
            parameter, policy, ..
        } => format!("Cred {parameter} {policy}"),
        other => format!("{other:?}"),
    }
}

pub(super) struct Package {
    pub id: String,
    pub entries: BTreeMap<String, Vec<(String, String)>>,
    pub grants: Vec<Grant>,
    pub files: BTreeMap<String, String>,
    pub pins: Vec<String>,
}

impl Package {
    pub fn requested(&self) -> Vec<String> {
        self.grants.iter().map(grant_text).collect()
    }

    /// Exclude the identity-bound Store `Dir` slot from class ceilings while keeping
    /// `requested()` intact for the package itself.
    pub fn class_ceiling(&self) -> Vec<String> {
        let mut skipped_store_dir = false;
        self.grants
            .iter()
            .filter(|g| {
                if !skipped_store_dir && matches!(g, Grant::Dir(_)) {
                    skipped_store_dir = true;
                    return false;
                }
                true
            })
            .map(grant_text)
            .collect()
    }
    pub fn check(&self, r: &Fact, function: &str) -> Result<(), String> {
        if matches!(
            r.kind,
            Kind::Entry
                | Kind::LocalProgram
                | Kind::Host
                | Kind::Local
                | Kind::Job
                | Kind::Assets
                | Kind::PlaceAssets
                | Kind::Link
                | Kind::PrivateEnv
                | Kind::ProgramInput
                | Kind::Bundle
        ) {
            let parameters = self.entries.get(function).ok_or("missing public entry")?;
            if matches!(r.kind, Kind::Assets | Kind::PlaceAssets) {
                let index = parameters
                    .iter()
                    .filter(|(_, ty)| ty == "Dir")
                    .position(|(name, _)| name == &r.slot)
                    .ok_or("missing Dir parameter")?;
                let dirs = self.grants.iter().filter(|g| {
                    matches!(
                        g,
                        Grant::Dir(_)
                            | Grant::ReadOnlyDir(_)
                            | Grant::InstalledDir(_)
                            | Grant::ScopedDir { .. }
                    )
                });
                if !matches!(
                    dirs.into_iter().nth(index),
                    Some(Grant::ReadOnlyDir(_) | Grant::InstalledDir(_))
                ) {
                    return Err("asset needs a read-only Dir grant".into());
                }
            }
            if matches!(r.kind, Kind::Link | Kind::PrivateEnv | Kind::ProgramInput)
                && !parameters.iter().any(|(_, ty)| ty == "Env")
            {
                return Err("missing Env parameter".into());
            }
            if r.kind == Kind::Bundle && !parameters.iter().any(|(_, ty)| ty == "Exec") {
                return Err("missing Exec parameter".into());
            }
        }

        if r.kind == Kind::Bundle
            && !self
                .grants
                .iter()
                .any(|g| matches!(g,Grant::Exec{profiles,..}|Grant::InstalledExec{profiles,..} if profiles.contains(&r.slot)))
        {
            return Err("missing Exec profile".into());
        }
        if matches!(r.kind, Kind::Link | Kind::PrivateEnv | Kind::ProgramInput) {
            let decoded = grants::decode(self.grants.clone())?;
            if !decoded.env.is_some_and(|env| env.covers(&r.slot)) {
                return Err("input outside requested Env grant".into());
            }
            if r.kind == Kind::PrivateEnv {
                let address: std::net::SocketAddr = r
                    .address
                    .parse()
                    .map_err(|_| "private delivery requires a fixed address and port")?;
                let record = hirsel_core_net::ip_record(address.ip());
                let hi = u64::from_be_bytes(record[1..9].try_into().unwrap());
                let lo = u64::from_be_bytes(record[9..].try_into().unwrap());
                let direction = match r.protocol {
                    Protocol::Stream | Protocol::Http => AddressDirection::Connect,
                    Protocol::Datagram => AddressDirection::UdpSend,
                    _ => return Err("unsupported private delivery".into()),
                };
                if address.port() == 0
                    || hirsel_core_net::address_denial(
                        decoded.net_rules.iter().filter_map(GrantRule::as_address),
                        direction,
                        record[0],
                        hi,
                        lo,
                        address.port(),
                    )
                    .is_some()
                {
                    return Err("private endpoint outside requested Net grant".into());
                }
            }
        }
        Ok(())
    }
}

impl Capture {
    pub(super) fn packages(&self) -> Result<BTreeMap<String, Package>, String> {
        let workspace = &self.resolution.workspace;
        let mut packages = BTreeMap::new();
        for (id, member) in &workspace.members {
            let mut files = BTreeMap::new();
            let mut pins = BTreeSet::new();
            let mut seen = BTreeSet::new();
            let mut pending = vec![id];
            while let Some(next) = pending.pop() {
                if !seen.insert(next) {
                    continue;
                }
                let other = &workspace.members[next];
                let prefix = other.directory.clone();
                let mut file = |path: &str, bytes: &[u8]| {
                    files.insert(
                        prefix.join(path).to_string_lossy().into_owned(),
                        digest(bytes),
                    );
                };
                file(
                    "hirsel.hcfg",
                    workspace
                        .member_manifest(other)
                        .ok_or("missing captured manifest")?,
                );
                for (path, source) in &other.content.files {
                    file(path, &source.bytes)
                }
                for (path, bytes) in &other.content.assets {
                    file(path, bytes)
                }
                if !other.content.foreign.is_empty() {
                    pins.insert(other.content.foreign_stamp().to_string());
                }
                for (dependency, edge) in &other.edges {
                    match edge {
                        Edge::Member => pending.push(dependency),
                        Edge::Published(root, _) => {
                            if workspace.members.contains_key(dependency) {
                                pending.push(dependency)
                            } else {
                                pins.insert(
                                    self.resolution
                                        .published
                                        .get(dependency)
                                        .unwrap_or(root)
                                        .to_string(),
                                );
                            }
                        }
                        Edge::Toolchain => {
                            pins.insert(dependency.to_string());
                        }
                    }
                }
            }
            let selector = member
                .directory
                .to_str()
                .ok_or("invalid package directory")?;
            let selector = if selector.is_empty() { "." } else { selector };
            let grants = member
                .package
                .program
                .as_ref()
                .and_then(|p| p.grants.clone())
                .unwrap_or_default();
            packages.insert(
                selector.into(),
                Package {
                    id: id.to_string(),
                    entries: entries(member),
                    grants,
                    files,
                    pins: pins.into_iter().collect(),
                },
            );
        }
        Ok(packages)
    }

    /// A source-free class ceiling never enters the executable package reader.
    pub(super) fn ceiling(
        &self,
        selector: &str,
        unresolved: &mut Vec<String>,
    ) -> Result<Package, String> {
        path_rule(selector, "")?;
        let path = Path::new(selector).join("hirsel.hcfg");
        let bytes = walk(&self.resolution.workspace.root, &path)
            .and_then(|f| f.read(4 << 20))
            .map_err(|e| e.explain("workspace", "a template manifest"))?
            .bytes;
        let manifest = cfg::Package::read(&bytes, Limits::default())
            .map_err(|e| e.render(Some(&path), &bytes))?;
        if !manifest.sources.is_empty() || manifest.deploy.is_some() || manifest.foreign.is_some() {
            return Err("expected a manifest-only template".into());
        }
        let grants = manifest
            .program
            .and_then(|p| p.grants)
            .ok_or("missing explicit template ceiling")?;
        grants::decode(grants.clone())?;
        let mut pins = Vec::new();
        for (_, dependency) in manifest.dependencies {
            match dependency {
                cfg::Dependency::Published {
                    package,
                    major,
                    root,
                    ..
                } => {
                    let root = Root::parse(&root).ok_or("invalid published root")?;
                    let id = Id {
                        name: package,
                        major,
                    };
                    if let Some(library) = self.resolution.libraries.get(&root) {
                        if library.content.id != id {
                            return Err("template root identity mismatch".into());
                        }
                    } else {
                        match self
                            .resolution
                            .store
                            .cache
                            .read(root)
                            .map_err(|e| e.to_string())?
                        {
                            hirsel_pkg::package_store::Entry::Present(l) if l.content.id == id => {
                                ()
                            }
                            hirsel_pkg::package_store::Entry::Missing => {
                                unresolved.push(format!("package {id} {root}"))
                            }
                            _ => return Err("invalid template package root".into()),
                        }
                    }
                    pins.push(root.to_string());
                }
                cfg::Dependency::Toolchain { package, major, .. }
                    if hirsel_pkg::package_content::toolchain_major(&package) == Some(major) =>
                {
                    pins.push(format!("{package}@{major}"));
                }
                _ => return Err("template dependency needs an exact root".into()),
            }
        }
        pins.sort();
        Ok(Package {
            entries: BTreeMap::new(),
            id: format!("{}@{}", manifest.name, manifest.version),
            grants,
            pins,
            files: BTreeMap::from([(path.to_string_lossy().into_owned(), digest(&bytes))]),
        })
    }

    pub(super) fn assets(&self, directory: &str) -> Result<BTreeMap<String, String>, String> {
        path_rule(directory, "")?;
        let mut files = BTreeMap::new();
        let mut todo = vec![Path::new(directory).to_owned()];
        let mut left = 256 << 20;
        while let Some(path) = todo.pop() {
            let full = self.root().join(&path);
            let dir = walk(&self.resolution.workspace.root, &path)
                .map_err(|e| e.explain("workspace", "an asset directory"))?;
            if dir.path != path {
                return Err("asset directory alias".into());
            }
            dir.directory()
                .map_err(|e| e.explain("workspace", "an asset directory"))?;
            for entry in std::fs::read_dir(full).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let next = path.join(entry.file_name());
                let name = next.to_str().ok_or("invalid asset path")?;
                asset_path_rule(name)?;
                let kind = entry.file_type().map_err(|e| e.to_string())?;
                if kind.is_dir() {
                    todo.push(next)
                } else if kind.is_file() {
                    let bytes = walk(&self.resolution.workspace.root, &next)
                        .and_then(|f| f.read(left))
                        .map_err(|e| e.explain("workspace", "an asset file"))?
                        .bytes;
                    left -= bytes.len();
                    files.insert(name.to_owned(), digest(&bytes));
                } else {
                    return Err("unexpected file in asset tree".into());
                }
            }
        }
        Ok(files)
    }
}

fn asset_path_rule(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > 1024 {
        return Err("path over 1024 bytes".into());
    }
    if path.starts_with('/') || path.ends_with('/') || path.contains('\0') || path.contains('\\') {
        return Err(format!("bad asset path {path:?}"));
    }
    for component in path.split('/') {
        if component.is_empty() || component.len() > 255 {
            return Err("component over 255 bytes".into());
        }
        // A served tree keeps dotfiles such as `.well-known`; only `.` and `..` are refused.
        let name = component.strip_prefix('.').unwrap_or(component);
        let mut bytes = name.bytes();
        let first = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'+';
        if !bytes.next().is_some_and(first) || !bytes.all(|b| first(b) || b".-".contains(&b)) {
            return Err(format!("bad component {component:?}"));
        }
    }
    Ok(())
}

pub(super) fn ship(files: &mut Vec<File>, r: &Fact, inventory: &BTreeMap<String, String>) {
    let directory = match r.kind {
        Kind::Bundle => format!("bundle/{}", r.slot),
        Kind::Assets | Kind::PlaceAssets => format!("assets/{}", r.slot),
        _ => "package".into(),
    };
    for (source, digest) in inventory {
        let relative = if matches!(r.kind, Kind::Assets | Kind::PlaceAssets) {
            source
                .strip_prefix(&r.value)
                .unwrap()
                .trim_start_matches('/')
        } else {
            source
        };
        files.push(File {
            owner: r.key.clone(),
            destination: format!("{directory}/{relative}"),
            source: source.clone(),
            digest: digest.clone(),
            reason: r.kind,
        });
    }
}

fn entries(
    member: &hirsel_pkg::package_workspace::Member,
) -> BTreeMap<String, Vec<(String, String)>> {
    use hirsel_core_syntax::{NodeKind, ParseMode, Symbols, parse_bytes};
    let mut entries = BTreeMap::new();
    let main = &member.package.entry.0;
    for source in member.content.files.values() {
        let parsed = parse_bytes(&source.bytes, ParseMode::Source, &mut Symbols::default());
        let syntax = &parsed.syntax;
        let tree = &syntax.tree;
        for item in syntax.items() {
            let node = tree.node(item.root);
            if node.kind != NodeKind::Function
                || !tree
                    .children(item.root)
                    .iter()
                    .any(|&id| tree.node(id).kind == NodeKind::Public)
            {
                continue;
            }
            let Some(token) = node.token else { continue };
            let name = tree.token_text(item.text, token);
            let mut params = Vec::new();
            for &id in tree.children(item.root) {
                if tree.node(id).kind != NodeKind::Parameters {
                    continue;
                }
                for &param in tree.children(id) {
                    let Some(token) = tree.node(param).token else {
                        continue;
                    };
                    let Some(&ty) = tree.children(param).first() else {
                        continue;
                    };
                    let span = tree.node(ty).origin.span;
                    let kind = &item.text[(item.file_offset + span.start) as usize
                        ..(item.file_offset + span.end) as usize];
                    params.push((
                        tree.token_text(item.text, token).to_owned(),
                        kind.to_owned(),
                    ));
                }
            }
            if main.modules == source.module && main.name == name {
                entries.insert(String::new(), params.clone());
            }
            entries.insert(format!("{}.{name}", source.module.join(".")), params);
        }
    }
    entries
}
