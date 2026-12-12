use crate::package_content::{Binding, Id, Library, PackageArchive, Root, check_identity};
use crate::package_manifest::{Selections, SourceLocation, name::Version};
use crate::package_sources::{Entry, Frame, Libraries, PackageSources};
use crate::package_workspace::{Edge, Member, Workspace};
use bytes::Bytes;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

mod archive;
mod directory;
pub use directory::open_directory;
mod guest_archives;
mod minimums;
pub use minimums::{MinimumBound, MinimumBounds};
mod pins;
use crate::package_workspace::supply;
use archive::{archive_entries, git_archive, member_root};
pub(crate) use pins::{exact_pin, via};
use pins::{incoming, source, toolchain_bound};

type Failure = Box<dyn std::error::Error>;
type Declarations = BTreeMap<Root, (Id, SourceLocation)>;
pub type Members = BTreeMap<Id, Member>;
type Encoded = BTreeMap<Id, (Root, Library)>;

pub enum FetchRequest<'a> {
    Bundle(&'a Id, Root, &'a SourceLocation),
    Frames(&'a [Frame<'a>]),
}

pub type Fetch<'a> = dyn FnMut(FetchRequest<'_>) -> Result<Libraries, Failure> + 'a;

pub struct Resolution {
    pub workspace: Workspace,
    pub libraries: Libraries,
    /// The installed toolchain packages other than std that the workspace's closure binds.
    pub toolchain: BTreeSet<Id>,
    pub published: BTreeMap<Id, Root>,
    pub store: PackageSources,
    declarations: Declarations,
    encoded: BTreeMap<Id, (Root, Library)>,
}

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum Node {
    Member(Id),
    Published(Id, Root),
    /// An installed toolchain package: its bindings are the toolchain's, and a published one among them
    /// is pinned (section 5).
    Toolchain(Id),
}

impl Node {
    fn id(&self) -> &Id {
        match self {
            Self::Member(id) | Self::Published(id, _) | Self::Toolchain(id) => id,
        }
    }
}

type Paths = BTreeMap<Node, Vec<Id>>;

fn path_order(left: &[Id], right: &[Id]) -> std::cmp::Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

fn path_text(path: &[Id]) -> String {
    path.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" -> ")
}

struct Graph<'a> {
    members: &'a Members,
    selections: &'a Selections,
    manifest: &'a Path,
}

impl Graph<'_> {
    fn destination(&self, id: &Id, recorded: Root) -> Node {
        if self.members.contains_key(id) {
            Node::Member(id.clone())
        } else {
            let root = self.selections.get(id).map_or(recorded, |(root, _)| *root);
            Node::Published(id.clone(), root)
        }
    }

    fn children(&self, node: &Node, libraries: &Libraries) -> Vec<Node> {
        match node {
            Node::Member(id) => self.members[id]
                .edges
                .iter()
                .map(|(id, edge)| match edge {
                    Edge::Toolchain => self.bound(id.clone(), None),
                    Edge::Member => Node::Member(id.clone()),
                    Edge::Published(root, _) => self.destination(id, *root),
                })
                .collect(),
            Node::Published(_, root) => libraries
                .get(root)
                .into_iter()
                .flat_map(|library| library.content.edges())
                .map(|(id, root)| self.bound(id, root))
                .collect(),
            Node::Toolchain(id) => crate::package_content::toolchain_bindings(id)
                .unwrap_or_default()
                .into_iter()
                .map(|(id, pin)| self.bound(id, pin))
                .collect(),
        }
    }

    fn toolchain_member(&self, id: &Id) -> bool {
        self.members
            .get(id)
            .is_some_and(|member| member.is_toolchain())
    }

    /// A binding without a root uses the workspace source when the invoker's
    /// library root supplies that identity.
    fn bound(&self, id: Id, root: Option<Root>) -> Node {
        match root {
            Some(root) => self.destination(&id, root),
            None if self.toolchain_member(&id) => Node::Member(id),
            None => Node::Toolchain(id),
        }
    }

    fn closure(&self, head: &Id, libraries: &Libraries) -> BTreeSet<Node> {
        let mut reached = BTreeSet::new();
        let mut pending = vec![Node::Member(head.clone())];
        while let Some(node) = pending.pop() {
            if reached.insert(node.clone()) {
                pending.extend(self.children(&node, libraries));
            }
        }
        reached
    }
}

fn best_paths(graph: &Graph, libraries: &Libraries) -> Paths {
    let members = graph.members;
    let bound: BTreeSet<_> = members
        .values()
        .flat_map(|member| {
            member
                .edges
                .iter()
                .filter_map(|(id, edge)| matches!(edge, Edge::Member).then_some(id))
        })
        .collect();
    let queue = members
        .iter()
        .filter(|(id, member)| !bound.contains(*id) && !member.supplied())
        .map(|(id, _)| id)
        .map(|id| (1, vec![id.clone()], Node::Member(id.clone())))
        .collect();
    walk_paths(graph, libraries, queue)
}

fn walk_paths(
    graph: &Graph<'_>,
    libraries: &Libraries,
    mut queue: BTreeSet<(usize, Vec<Id>, Node)>,
) -> Paths {
    let mut paths = BTreeMap::new();
    while let Some((_, path, node)) = queue.pop_first() {
        if paths.contains_key(&node) {
            continue;
        }
        for child in graph.children(&node, libraries) {
            if !paths.contains_key(&child) {
                let mut child_path = path.clone();
                child_path.push(child.id().clone());
                queue.insert((child_path.len(), child_path, child));
            }
        }
        paths.insert(node, path);
    }
    paths
}

fn carrier<'a>(
    root: Root,
    graph: &Graph<'_>,
    libraries: &'a Libraries,
    declared: &Declarations,
    paths: &Paths,
) -> Option<(Root, Option<&'a Id>)> {
    let mut visited = BTreeSet::from([root]);
    let mut frontier = BTreeMap::from([(root, None)]);
    while !frontier.is_empty() {
        let mut binders = BTreeMap::new();
        for (root, library) in libraries {
            if !visited.insert(*root) {
                continue;
            }
            if let Some(floor) = library.content.bindings.values().find_map(|(id, binding)| {
                let (recorded, is_floor) = match binding {
                    Binding::Toolchain => return None,
                    Binding::Exact(root) => (*root, false),
                    Binding::Floor { tested, .. } => (*tested, true),
                };
                let Node::Published(_, child) = graph.destination(id, recorded) else {
                    return None;
                };
                frontier
                    .get(&child)
                    .map(|floor: &Option<&Id>| floor.or(is_floor.then_some(id)))
            }) {
                binders.insert(*root, floor);
            } else {
                visited.remove(root);
            }
        }
        if let Some((&nearest, &floor)) = binders
            .iter()
            .filter(|(root, _)| declared.contains_key(root))
            .min_by(|(a, _), (b, _)| {
                let path =
                    |root| &paths[&Node::Published(libraries[&root].content.id.clone(), root)];
                path_order(path(**a), path(**b)).then_with(|| a.cmp(b))
            })
        {
            return Some((nearest, floor));
        }
        frontier = binders;
    }
    None
}

fn fill_sources<'a>(
    pending: &[(Id, Root, &str)],
    cached: &mut Libraries,
    fetch: &mut Fetch<'_>,
    mut locate: impl FnMut(Root) -> Option<(&'a Id, Root, &'a SourceLocation, Option<&'a Id>)>,
) -> Result<(), Failure> {
    let mut frames = Vec::new();
    for (id, root, _) in pending {
        if cached.contains_key(root) {
            continue;
        }
        let Some((binder, carrier, source, floor)) = locate(*root) else {
            continue;
        };
        if let SourceLocation::Registry(origin) = source {
            frames.push(Frame {
                id,
                root: *root,
                carrier: binder,
                origin,
                floor,
            });
        } else {
            if !frames.is_empty() {
                cached.extend(fetch(FetchRequest::Frames(&frames))?);
                frames.clear();
            }
            if !cached.contains_key(root) {
                cached.extend(fetch(FetchRequest::Bundle(binder, carrier, source))?);
            }
        }
    }
    if !frames.is_empty() {
        cached.extend(fetch(FetchRequest::Frames(&frames))?);
    }
    Ok(())
}

/// Resolution step 3 over a member graph: every published root the members reach, from
/// `cached`, then the store, then its declared source, then its nearest carrier's.
fn acquire(
    graph: &Graph,
    store: &PackageSources,
    offline: bool,
    mut cached: Libraries,
    fetch: &mut Fetch<'_>,
) -> Result<(Libraries, Declarations), Failure> {
    // A supplied package's sources fetch what it binds, but its lock rows name it as the
    // toolchain package that pins them, so they stay out of `declared`.
    let mut declared = BTreeMap::new();
    let mut carried = BTreeMap::new();
    for member in graph.members.values() {
        let declared = if member.supplied() {
            &mut carried
        } else {
            &mut declared
        };
        for (id, edge) in &member.edges {
            if let Edge::Published(root, Some(source)) = edge
                && !graph.members.contains_key(id)
                && graph
                    .selections
                    .get(id)
                    .is_none_or(|(selected, source)| selected == root && source.is_none())
            {
                declared
                    .entry(*root)
                    .or_insert_with(|| (id.clone(), source.clone()));
            }
        }
    }
    let mut libraries = BTreeMap::new();
    loop {
        let mut pending = Vec::new();
        let mut seen = BTreeSet::new();
        let mut opened = false;
        let toolchain = toolchain_bound(graph, &libraries);
        let reached: BTreeSet<_> = incoming(graph.members, &libraries, &toolchain)
            .into_iter()
            .map(|(id, root)| graph.destination(&id, root))
            .collect();
        let reached: Vec<_> = reached.into_iter().collect();
        for nodes in reached.chunks(32) {
            let roots: Vec<_> = nodes
                .iter()
                .filter_map(|node| match node {
                    Node::Published(_, root)
                        if !libraries.contains_key(root)
                            && !cached.contains_key(root)
                            && !crate::package_content::is_vendored(*root)
                            && seen.insert(*root) =>
                    {
                        Some(*root)
                    }
                    _ => None,
                })
                .collect();
            let mut entries = store.cache.read_batch(&roots);
            for node in nodes.iter().cloned() {
                let Node::Published(id, root) = node else {
                    continue;
                };
                if let Some((_, Some(source))) = graph.selections.get(&id) {
                    declared
                        .entry(root)
                        .or_insert_with(|| (id.clone(), source.clone()));
                }
                if let Some(library) = libraries.get(&root) {
                    check_identity(&id, root, &library.content.id)?;
                    continue;
                }
                // The toolchain's vendored copy answers a root before the store: the toolchain
                // build checked it against its name. A fetched bundle also carries the packages
                // its head binds by path. Each answers a declared git source only with that
                // source's commit record (GIT-12), so an edited rev or another dir is fetched.
                let source = declared
                    .get(&root)
                    .or_else(|| carried.get(&root))
                    .map(|(_, source)| source);
                let entry = match cached.remove(&root) {
                    Some(_) if !store.cache.supplies(source, root)? => Entry::Missing,
                    Some(library) => Entry::Present(library),
                    None => match crate::package_content::vendored(root) {
                        Some(_) if !store.cache.supplies(source, root)? => Entry::Missing,
                        Some(library) => Entry::Present(library?),
                        None => match entries.remove(&root) {
                            Some(entry) => match entry.map_err(|error| -> Failure {
                                if let Some(minimum) = error.get_ref().and_then(|error| {
                                    error.downcast_ref::<hirsel_pkg::package_store::UnsatisfiedMinimum>()
                                }) {
                                    let paths = best_paths(graph, &libraries);
                                    let required_by = paths.get(&Node::Published(id.clone(), root))
                                        .map(|path| format!("\n  required by: {}", path_text(path)))
                                        .unwrap_or_default();
                                    let subject = minimum.subject.as_ref().filter(|(named, _)| named == &id)
                                        .map_or_else(|| id.to_string(), |(_, version)| format!("{id} {version}"));
                                    return format!("{subject} {minimum}{required_by}\n  {}",
                                        hirsel_core_ids::hirsel_version::minimum_remedy(),
                                    ).into();
                                }
                                if let Some(encoding) = error.get_ref().and_then(|error| {
                                    error.downcast_ref::<hirsel_pkg::package_store::UnsupportedEncoding>()
                                }) {
                                    let paths = best_paths(graph, &libraries);
                                    let required_by = paths.get(&Node::Published(id.clone(), root))
                                        .map(|path| format!("\n  required by: {}", path_text(path)))
                                        .unwrap_or_default();
                                    return format!("{id} {root} {encoding}{required_by}").into();
                                }
                                error.into()
                            })? {
                                Entry::Present(_) if !store.cache.supplies(source, root)? => {
                                    Entry::Missing
                                }
                                entry => entry,
                            },
                            None => continue,
                        },
                    },
                };
                match entry {
                    Entry::Present(library) => {
                        check_identity(&id, root, &library.content.id)?;
                        libraries.insert(root, library);
                        opened = true;
                    }
                    Entry::Missing => pending.push((id, root, "is not in")),
                    Entry::Damaged => pending.push((id, root, "is damaged in")),
                }
            }
        }
        if offline {
            if let Some((id, root, status)) = pending.first() {
                return Err(format!("{id} {root} {status} the package store, and --offline does not fetch (source {})",
                    source(&declared, &libraries, &toolchain, *root)).into());
            }
            if opened {
                continue;
            }
            break;
        }

        fill_sources(&pending, &mut cached, fetch, |root| {
            declared
                .get(&root)
                .or_else(|| carried.get(&root))
                .map(|(id, source)| (id, root, source, None))
        })?;
        let mut acquired = opened;
        for (id, root, _) in &pending {
            if let Some(library) = cached.remove(root) {
                check_identity(id, *root, &library.content.id)?;
                libraries.insert(*root, library);
                acquired = true;
            }
        }
        if acquired {
            continue;
        }
        let Some((missing, root, _)) = pending.first() else {
            break;
        };
        let paths = best_paths(graph, &libraries);
        fill_sources(&pending, &mut cached, fetch, |root| {
            let (nearest, floor) = carrier(root, graph, &libraries, &declared, &paths)?;
            let (binder, source) = &declared[&nearest];
            Some((binder, nearest, source, floor))
        })?;
        if !pending.iter().any(|(_, root, _)| cached.contains_key(root)) {
            return Err(format!(
                "{missing} {root} is not in the package store and its binding names no source"
            )
            .into());
        }
    }
    Ok((libraries, declared))
}

/// What a resolved member graph binds: the toolchain closure and one root per published id,
/// refusing a toolchain clash, a diamond and a member bound to a root that is not its own.
fn settle(
    graph: &Graph,
    libraries: &Libraries,
    encoded: &mut Encoded,
    packing: Option<&Id>,
) -> Result<(BTreeSet<Id>, BTreeMap<Id, Root>), Failure> {
    let members = graph.members;
    let paths = best_paths(graph, libraries);
    let packed = packing.map(|id| graph.closure(id, libraries));
    let toolchain = toolchain_bound(graph, libraries);
    let incoming = incoming(members, libraries, &toolchain);
    if let Some(id) = toolchain
        .iter()
        .find(|id| members.contains_key(id) || incoming.iter().any(|(bound, _)| bound == *id))
    {
        return Err(pins::toolchain_clash(graph, libraries, &toolchain, &incoming, id).into());
    }
    let edges = requirements(members, libraries, &paths, packed.as_ref());
    let mut published = BTreeMap::new();
    for (id, requirements) in edges {
        let chosen = if let Some(member) = members.get(&id) {
            let dir = member.directory.to_str().unwrap();
            Some(Choice {
                root: member_root(members, encoded, &id)?,
                version: &member.content.version,
                by: format!("the member {}", if dir.is_empty() { "." } else { dir }),
                path: &paths[&Node::Member(id.clone())],
            })
        } else {
            graph.selections.get(&id).map(|(root, _)| Choice {
                root: *root,
                version: &libraries[root].content.version,
                by: format!("selected in {}", graph.manifest.display()),
                path: &requirements
                    .iter()
                    .find(|e| e.root == *root)
                    .unwrap_or(&requirements[0])
                    .path,
            })
        };
        let root = bind(&id, &requirements, libraries, chosen)?;
        published.insert(id, root);
    }
    for (id, (root, _)) in graph.selections {
        if !published.contains_key(id) {
            eprintln!(
                "hirsel: {}: selections.{id} selects {root}, which no edge of the closure names; hirsel update removes it",
                graph.manifest.display()
            );
        }
    }
    minimums::check(graph, libraries)?;
    Ok((toolchain, published))
}

fn requirements(
    members: &Members,
    libraries: &Libraries,
    paths: &Paths,
    packed: Option<&BTreeSet<Node>>,
) -> BTreeMap<Id, Vec<Requirement>> {
    let mut edges = BTreeMap::<Id, Vec<Requirement>>::new();
    for (node, path) in paths {
        let bindings: BTreeMap<Id, Binding> = match node {
            Node::Member(id) => members[id]
                .edges
                .iter()
                .filter_map(|(id, edge)| match edge {
                    Edge::Published(root, _) => Some((id.clone(), Binding::Exact(*root))),
                    _ => None,
                })
                .collect(),
            Node::Published(_, root) => libraries[root]
                .content
                .bindings
                .values()
                .map(|(id, binding)| (id.clone(), *binding))
                .collect(),
            Node::Toolchain(id) => crate::package_content::toolchain_bindings(id)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(id, pin)| Some((id, Binding::Exact(pin?))))
                .collect(),
        };
        for (id, binding) in bindings {
            if let Some(root) = binding.root() {
                let mut path = path.clone();
                path.push(id.clone());
                edges.entry(id.clone()).or_default().push(Requirement {
                    path,
                    binding,
                    root,
                    packed: packed.is_some_and(|closure| closure.contains(node)),
                });
            }
        }
    }
    for requirements in edges.values_mut() {
        requirements.sort_by(|a, b| path_order(&a.path, &b.path));
    }
    edges
}

pub fn registry_inputs(
    workspace: &Workspace,
    store: &PackageSources,
    cached: Libraries,
    fetched: &mut BTreeSet<String>,
) -> Result<Libraries, Failure> {
    let manifest = workspace.directory.join(crate::package_dir::MANIFEST);
    let graph = Graph {
        manifest: &manifest,
        members: &workspace.members,
        selections: &workspace.selections,
    };
    let mut fetch = |request: FetchRequest<'_>| match request {
        FetchRequest::Bundle(id, root, source) => {
            Ok(store.fetch(workspace, id, root, source, fetched)?.0.entries)
        }
        FetchRequest::Frames(frames) => store.registry().fetch_frames(frames, fetched),
    };
    Ok(acquire(&graph, store, false, cached, &mut fetch)?.0)
}

mod selection;
pub use selection::select;

struct Requirement {
    path: Vec<Id>,
    binding: Binding,
    root: Root,
    packed: bool,
}

impl Requirement {
    fn floor(&self, major: u32) -> Option<Version> {
        match self.binding {
            Binding::Floor { minor, patch, .. } => Some(Version {
                major,
                minor,
                patch,
                pre: String::new(),
            }),
            _ => None,
        }
    }

    fn accepts(&self, root: Root, version: &Version) -> bool {
        self.binding.accepts(root, version)
    }
}

struct Choice<'a> {
    root: Root,
    version: &'a Version,
    by: String,
    path: &'a [Id],
}

fn check_versions(
    id: &Id,
    edges: &[Requirement],
    libraries: &Libraries,
    choice: Option<&Choice>,
) -> Result<(), Failure> {
    let mut claims = Vec::new();
    if let Some(choice) = choice {
        claims.push((choice.path, choice.root, choice.version.clone()));
    }
    for edge in edges {
        if let Some(bound) = edge.floor(id.major) {
            claims.push((edge.path.as_slice(), edge.root, bound));
        }
        if let Some(library) = libraries.get(&edge.root)
            && library.content.id == *id
        {
            claims.push((
                edge.path.as_slice(),
                edge.root,
                library.content.version.clone(),
            ));
        }
    }
    claims.sort_by(|a, b| path_order(a.0, b.0));
    let mut versions = BTreeMap::new();
    for (path, root, version) in claims {
        let (first_path, first_root) = *versions.entry(version.clone()).or_insert((path, root));
        if first_root != root {
            return Err(format!(
                "{id} {version} is two roots:\n  {} = {first_root}\n  {} = {root}",
                path_text(first_path),
                path_text(path)
            )
            .into());
        }
    }
    Ok(())
}

/// Requirements arrive in refusal path order. A displaced exact pin has no known version.
fn bind(
    id: &Id,
    edges: &[Requirement],
    libraries: &Libraries,
    chosen: Option<Choice>,
) -> Result<Root, Failure> {
    check_versions(id, edges, libraries, chosen.as_ref())?;
    if let Some(Choice {
        root, version, by, ..
    }) = chosen
    {
        for edge in edges {
            if edge.accepts(root, version) {
                continue;
            }
            let path = path_text(&edge.path);
            if let Some(bound) = edge.floor(id.major) {
                let requires = if id.major == 0 {
                    format!("{bound} or a later 0.{}.x", bound.minor)
                } else {
                    format!("at least {bound}")
                };
                return Err(format!(
                    "{id} is bound to {version} {root} ({by}), but {path} requires {requires}"
                )
                .into());
            }
            let binder = &edge.path[edge.path.len() - 2];
            if edge.packed {
                return Err(pack_displaced(binder, id, edge.root, root).into());
            }
            return Err(format!(
                "{id} is bound to {root} ({by}), but {}\n\n\
                 hint: Rebind {binder}'s dependency on {id} to {root}, or republish \
                 {binder} with a floor edge for {id} that accepts {version}. \
                 For a local override, put {binder} in the workspace and bind {id} with `Path`.",
                exact_pin(&edge.path, edge.root)
            )
            .into());
        }
        return Ok(root);
    }
    let roots: BTreeSet<_> = edges.iter().map(|edge| edge.root).collect();
    if roots.len() == 1 {
        return Ok(edges[0].root);
    }
    let mut refusal = format!("{id} is bound to more than one root:");
    for edge in edges {
        let kind = edge
            .floor(id.major)
            .map_or_else(|| "exact".into(), |v| format!("floor {v}"));
        refusal.push_str(&format!(
            "\n  {} = {} {kind}",
            path_text(&edge.path),
            edge.root
        ));
    }
    if roots.iter().any(|root| {
        edges
            .iter()
            .all(|edge| edge.accepts(*root, &libraries[root].content.version))
    }) {
        refusal.push_str(&format!(
            "\nto choose one root for every edge, run: hirsel update {id}"
        ));
    } else {
        let mut seen = BTreeSet::new();
        let exact: Vec<_> = edges
            .iter()
            .filter(|e| matches!(e.binding, Binding::Exact(_)))
            .map(|e| &e.path[e.path.len() - 2])
            .filter(|id| seen.insert(*id))
            .map(ToString::to_string)
            .collect();
        refusal.push_str(&format!(
            "\nno single root satisfies every edge; the exact edges of {} must name one root",
            exact.join(", ")
        ));
    }
    Err(refusal.into())
}

fn pack_displaced(binder: &Id, id: &Id, recorded: Root, effective: Root) -> String {
    format!(
        "pack: {binder} binds {id} {recorded} exactly, but this workspace builds it with {effective}; republish {binder} against {effective} or select {recorded}"
    )
}

/// Packs member `id` of a member graph read from a commit (GIT-2 steps 5 and 6): acquires
/// what it reaches through `fetch`, checks the graph as resolution does, and returns the
/// archive bytes and the decoded bundle, verified by the caller.
pub fn pack_members(
    mut members: Members,
    store: &PackageSources,
    selections: &Selections,
    manifest: &Path,
    fetch: &mut Fetch<'_>,
    id: &Id,
) -> Result<(Bytes, PackageArchive), Failure> {
    let graph = Graph {
        members: &members,
        selections,
        manifest,
    };
    let (libraries, _) = acquire(&graph, store, false, BTreeMap::new(), fetch)?;
    let mut encoded = BTreeMap::new();
    let pins = guest_archives::expand(&mut members, selections, &libraries, &mut encoded)?;
    let graph = Graph {
        members: &members,
        selections,
        manifest,
    };
    let (_, published) = settle(&graph, &libraries, &mut encoded, None)?;
    guest_archives::check(pins, &published)?;
    Ok(git_archive(
        &published,
        &members,
        &mut encoded,
        &libraries,
        id,
    )?)
}

impl Resolution {
    pub fn resolve(
        workspace: Workspace,
        store: PackageSources,
        offline: bool,
    ) -> Result<Self, Failure> {
        Self::resolve_cached(
            workspace,
            store,
            offline,
            BTreeMap::new(),
            &mut BTreeSet::new(),
        )
    }

    /// Resolve one canonical workspace test graph, including normal edges.
    pub fn resolve_tests(
        mut workspace: Workspace,
        store: PackageSources,
        offline: bool,
    ) -> Result<Self, Failure> {
        workspace.include_test_dependencies()?;
        Self::resolve(workspace, store, offline)
    }

    pub fn resolve_cached(
        workspace: Workspace,
        store: PackageSources,
        offline: bool,
        cached: Libraries,
        fetched: &mut BTreeSet<String>,
    ) -> Result<Self, Failure> {
        Self::resolve_with(workspace, store, offline, cached, fetched, None)
    }

    pub fn resolve_pack(
        workspace: Workspace,
        store: PackageSources,
        offline: bool,
        selected: &Id,
    ) -> Result<Self, Failure> {
        Self::resolve_with(
            workspace,
            store,
            offline,
            BTreeMap::new(),
            &mut BTreeSet::new(),
            Some(selected),
        )
    }

    fn resolve_with(
        mut workspace: Workspace,
        store: PackageSources,
        offline: bool,
        cached: Libraries,
        fetched: &mut BTreeSet<String>,
        packing: Option<&Id>,
    ) -> Result<Self, Failure> {
        let manifest = workspace.directory.join(crate::package_dir::MANIFEST);
        let mut inputs = Vec::new();
        let direct: Vec<_> = (workspace.members.values())
            .flat_map(|member| member.edges.iter())
            .filter(|(_, edge)| matches!(edge, Edge::Toolchain))
            .map(|(id, _)| id.clone())
            .collect();
        supply::supply(&mut workspace, &direct)?;
        let mut cached = cached;
        let (libraries, declarations) = loop {
            let graph = Graph {
                manifest: &manifest,
                members: &workspace.members,
                selections: &workspace.selections,
            };
            let mut fetch = |request: FetchRequest<'_>| match request {
                FetchRequest::Bundle(id, root, source) => {
                    let (archive, identity) = store.fetch(&workspace, id, root, source, fetched)?;
                    inputs.extend(identity);
                    Ok(archive.entries)
                }
                FetchRequest::Frames(frames) => store.registry().fetch_frames(frames, fetched),
            };
            let (libraries, declarations) = acquire(&graph, &store, offline, cached, &mut fetch)?;
            // A published library can bind a toolchain package the members do not.
            let bound = toolchain_bound(&graph, &libraries);
            if !supply::supply(&mut workspace, &bound)? {
                break (libraries, declarations);
            }
            cached = libraries;
        };
        let mut encoded = BTreeMap::new();
        let pins = guest_archives::expand(
            &mut workspace.members,
            &workspace.selections,
            &libraries,
            &mut encoded,
        )?;
        let graph = Graph {
            manifest: &manifest,
            members: &workspace.members,
            selections: &workspace.selections,
        };
        let (toolchain, published) = settle(&graph, &libraries, &mut encoded, packing)?;
        guest_archives::check(pins, &published)?;
        let toolchain = supply::with_supplied(&workspace, toolchain);
        for identity in inputs {
            workspace.record_input(identity);
        }
        Ok(Self {
            workspace,
            libraries,
            toolchain,
            store,
            declarations,
            published,
            encoded,
        })
    }

    /// Refresh the files for an editor check after the caller has compared the
    /// effective manifests and lock. Published libraries have already passed
    /// their pin checks. Local packed roots still depend on the files captured
    /// from disk and must be checked again against the resolved libraries.
    pub fn refresh_editor_sources(&mut self, mut workspace: Workspace) -> Result<(), Failure> {
        if self.workspace.includes_test_dependencies() {
            workspace.include_test_dependencies()?;
        }
        let supplied: Vec<_> = (self.workspace.members.iter())
            .filter(|(_, member)| member.supplied())
            .map(|(id, _)| id.clone())
            .collect();
        for id in supplied {
            let member = self.workspace.members.remove(&id).unwrap();
            workspace.members.entry(id).or_insert(member);
        }
        workspace = workspace.with_library_root(self.workspace.library_root());
        if self.encoded.is_empty() {
            // A carried supplied member already holds its generated sources.
            for (id, member) in workspace.members.iter_mut().filter(|(_, m)| !m.supplied()) {
                for module in member.package.guest_archives.keys() {
                    let path = format!("{module}.hirsel");
                    let generated = self.workspace.members[id].content.files[&path].clone();
                    member.content.files.insert(path, generated);
                }
            }
        } else {
            let mut encoded = BTreeMap::new();
            let pins = guest_archives::expand(
                &mut workspace.members,
                &workspace.selections,
                &self.libraries,
                &mut encoded,
            )?;
            let manifest = workspace.directory.join(crate::package_dir::MANIFEST);
            let graph = Graph {
                manifest: &manifest,
                members: &workspace.members,
                selections: &workspace.selections,
            };
            let (toolchain, published) = settle(&graph, &self.libraries, &mut encoded, None)?;
            guest_archives::check(pins, &published)?;
            self.toolchain = supply::with_supplied(&workspace, toolchain);
            self.published = published;
            self.encoded = encoded;
        }
        self.workspace = workspace;
        Ok(())
    }

    pub fn source(&self, root: Root) -> hirsel_pkg::package_lock::LockSource {
        source(&self.declarations, &self.libraries, &self.toolchain, root)
    }

    pub fn fetch_workspace_dependencies(&self, offline: bool) -> Result<(), Failure> {
        pins::fetch_workspace_dependencies(self, offline)
    }

    /// The selected member first, then each workspace member that reaches it.
    pub fn pack_checks<'a>(&'a self, selected: &'a Id) -> Vec<&'a Id> {
        let members = &self.workspace.members;
        let mut dependents: BTreeMap<&Id, Vec<&Id>> = BTreeMap::new();
        for (id, member) in members {
            for dependency in member.edges.keys() {
                dependents.entry(dependency).or_default().push(id);
            }
        }
        for (id, root) in &self.published {
            if members.contains_key(id) {
                continue;
            }
            for (dependency, _) in self.libraries[root].content.bindings.values() {
                dependents.entry(dependency).or_default().push(id);
            }
        }
        let mut reached = BTreeSet::new();
        let mut pending = vec![selected];
        while let Some(id) = pending.pop() {
            if reached.insert(id)
                && let Some(parents) = dependents.get(id)
            {
                pending.extend(parents);
            }
        }
        reached.remove(selected);
        std::iter::once(selected)
            .chain(reached.into_iter().filter(|id| members.contains_key(*id)))
            .collect()
    }

    /// The root actually recomputed from a coalesced member during frozen selection.
    /// A locator or a cache hit for published C cannot supply this witness.
    pub fn checked_member_root(&self, id: &Id) -> Option<Root> {
        self.encoded.get(id).map(|(root, _)| *root)
    }

    /// Compute the selected member's canonical root over this same captured graph.
    pub fn member_root(&mut self, id: &Id) -> Result<Root, String> {
        member_root(&self.workspace.members, &mut self.encoded, id)
    }
}

#[cfg(test)]
mod tests;
