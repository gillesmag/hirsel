use super::*;
use crate::registry_select::YoungTrials;

pub fn select(
    workspace: &Workspace,
    store: &PackageSources,
    trial: (Libraries, YoungTrials),
    requested: Option<(&Id, &Version)>,
    fetched: &mut BTreeSet<String>,
    registry: &mut crate::registry_select::Registry,
    named: impl Fn(&Id) -> bool,
) -> Result<(Selections, Libraries, YoungTrials), Failure> {
    let (cached, direct_trials) = trial;
    let manifest = workspace.directory.join(crate::package_dir::MANIFEST);
    let mut selections = Selections::new();
    let graph = Graph {
        manifest: &manifest,
        members: &workspace.members,
        selections: &Selections::new(),
    };
    let mut fetch = |request: FetchRequest<'_>| match request {
        FetchRequest::Bundle(id, root, source) => {
            Ok(store.fetch(workspace, id, root, source, fetched)?.0.entries)
        }
        FetchRequest::Frames(frames) => store.registry().fetch_frames(frames, fetched),
    };
    let (mut libraries, mut declared) = acquire(&graph, store, false, cached, &mut fetch)?;
    let mut seen = BTreeSet::new();
    loop {
        let graph = Graph {
            selections: &selections,
            ..graph
        };
        let paths = best_paths(&graph, &libraries);
        let bounds = MinimumBounds::from_graph(&graph, &libraries);
        let running = MinimumBound::running()?;
        let mut next = Selections::new();
        let mut young = direct_trials.clone();
        let logged = logged_floors(&graph, &libraries, &declared, &paths);
        let mut new_candidates = false;
        let mut refusals: Vec<Failure> = Vec::new();
        let mut matched = false;
        for (id, edges) in requirements(graph.members, &libraries, &paths, None) {
            if graph.members.contains_key(&id) {
                continue;
            }
            let version = requested
                .filter(|(target, _)| **target == id)
                .map(|(_, v)| v);
            let roots: BTreeSet<_> = edges.iter().map(|edge| edge.root).collect();
            if logged.contains(&id)
                && edges
                    .iter()
                    .all(|e| matches!(e.binding, Binding::Floor { .. }))
            {
                let prior = workspace.selections.get(&id);
                if named(&id) {
                    let origin = match registry.open(&id.name, None) {
                        Ok(origin) => origin,
                        Err(error) => {
                            refusals.push(error);
                            continue;
                        }
                    };
                    let tested = edges
                        .iter()
                        .max_by_key(|e| e.floor(id.major))
                        .expect("incoming floors")
                        .root;
                    let current = prior.map_or(tested, |(root, _)| *root);
                    let query = crate::registry_select::Query {
                        name: id.name.clone(),
                        major: Some(id.major),
                        exact: version.cloned(),
                    };
                    let selected = match registry
                        .select(
                            &query,
                            Some((&origin, current, &id.name)),
                            |id| bounds.get(id).or(running.as_ref()),
                            |root, v| edges.iter().all(|e| e.accepts(root, v)),
                        )
                        .and_then(|selected| selected.for_trial(store, &mut young))
                    {
                        Ok(selected) => selected,
                        Err(error) => {
                            refusals.push(error);
                            continue;
                        }
                    };
                    let root = selected.root;
                    if version.is_some() {
                        matched = true;
                    }
                    libraries.insert(root, selected.library);
                    if let Err(error) = check_versions(
                        &id,
                        &edges,
                        &libraries,
                        Some(&Choice {
                            root,
                            version: &libraries[&root].content.version,
                            by: origin.to_string(),
                            path: &edges[0].path,
                        }),
                    ) {
                        refusals.push(error);
                        continue;
                    }
                    if roots.iter().any(|r| *r != root) {
                        next.insert(id, (root, Some(SourceLocation::Registry(origin))));
                        new_candidates = true;
                    }
                    continue;
                } else if let Some((root, Some(source @ SourceLocation::Registry(_)))) = prior {
                    if roots.iter().any(|r| *r != *root) {
                        next.insert(id, (*root, Some(source.clone())));
                        new_candidates = true;
                    }
                    continue;
                }
            }
            for root in &roots {
                if !libraries.contains_key(root) {
                    let mut tested = selections.clone();
                    tested.insert(id.clone(), (*root, None));
                    let tested_graph = Graph {
                        selections: &tested,
                        ..graph
                    };
                    let (captured, _) =
                        acquire(&tested_graph, store, false, young.inputs()?, &mut fetch)?;
                    libraries.extend(captured);
                    if !libraries.contains_key(root) {
                        return Err(format!("{id} tested root {root} is unavailable").into());
                    }
                }
            }
            let choice = roots
                .iter()
                .filter_map(|root| {
                    let actual = &libraries[root].content.version;
                    if version == Some(actual) {
                        matched = true;
                    }
                    (version.is_none_or(|v| actual == v)
                        && edges.iter().all(|edge| edge.accepts(*root, actual)))
                    .then_some((actual, *root))
                })
                .max();
            if let Some((_, root)) = choice {
                if let Err(error) = check_versions(&id, &edges, &libraries, None) {
                    refusals.push(error);
                } else if roots.len() > 1 {
                    let source = selection_source(workspace, &declared, &id, root);
                    next.insert(id.clone(), (root, source));
                }
            } else if let Err(error) = bind(&id, &edges, &libraries, None) {
                refusals.push(error);
            } else if let Some(version) = version {
                let mut reason = format!("no edge names {id} version {version}");
                if let Some(edge) = edges
                    .iter()
                    .find(|e| matches!(e.binding, Binding::Exact(_)))
                {
                    reason.push('\n');
                    reason.push_str(&exact_pin(&edge.path, edge.root));
                }
                refusals.push(reason.into());
            }
        }
        if next == selections {
            if refusals.is_empty()
                && let Some((id, version)) = requested
                && !matched
            {
                refusals.push(format!("no edge names {id} version {version}").into());
            }
            if refusals.is_empty() {
                return Ok((next, libraries, young));
            }
            if let Some(found) =
                search_fixed_point(workspace, &graph, &libraries, &declared, requested)
            {
                return Ok((found, libraries, direct_trials));
            }
            return Err(combine_selection_refusals(refusals));
        }
        let roots: Vec<_> = next
            .iter()
            .map(|(id, (root, _))| (id.clone(), *root))
            .collect();
        if !seen.insert(roots) {
            if let Some(found) =
                search_fixed_point(workspace, &graph, &libraries, &declared, requested)
            {
                return Ok((found, libraries, direct_trials));
            }
            return Err("dependency selections do not settle on a single closure".into());
        }
        if new_candidates {
            let next_graph = Graph {
                selections: &next,
                ..graph
            };
            let (reached, sources) =
                acquire(&next_graph, store, false, young.inputs()?, &mut fetch)?;
            libraries.extend(reached);
            declared.extend(sources);
        }
        selections = next;
    }
}

fn combine_selection_refusals(mut refusals: Vec<Failure>) -> Failure {
    if refusals.len() == 1 {
        return refusals.pop().unwrap();
    }
    let mut seen = BTreeSet::new();
    let mut unique = Vec::new();
    for error in refusals {
        let text = error.to_string();
        if seen.insert(text.clone()) {
            unique.push(text);
        }
    }
    if unique.len() == 1 {
        return unique.pop().unwrap().into();
    }
    format!(
        "{} refusals in update plan:\n{}",
        unique.len(),
        unique
            .into_iter()
            .map(|text| format!("- {}", text.replace('\n', "\n  ")))
            .collect::<Vec<_>>()
            .join("\n")
    )
    .into()
}

fn selection_source(
    workspace: &Workspace,
    declared: &Declarations,
    id: &Id,
    root: Root,
) -> Option<SourceLocation> {
    let source = declared
        .get(&root)
        .map(|(_, source)| source.clone())
        .or_else(|| {
            workspace
                .selections
                .get(id)
                .filter(|(old, _)| *old == root)
                .and_then(|(_, source)| source.clone())
        });
    source.map(|mut source| {
        if let SourceLocation::Git(git) = &mut source {
            git.reference = None;
        }
        source
    })
}

/// Exact monotone fixed-point search when simultaneous iteration cycles or stalls behind
/// a displaced conflict. Every fixed point over non-registry roots is reachable from `{}`
/// by adding `(id, root)` entries drawn from current diamond roots; adding an entry only
/// shrinks the reached graph, so any already-selected identity whose diamond disappears or
/// any unsatisfied identity with no upstream open diamond prunes the branch immediately.
fn search_fixed_point(
    workspace: &Workspace,
    base: &Graph<'_>,
    libraries: &Libraries,
    declared: &Declarations,
    requested: Option<(&Id, &Version)>,
) -> Option<Selections> {
    let empty_selections = Selections::new();
    let empty = Graph {
        selections: &empty_selections,
        ..*base
    };
    let empty_paths = best_paths(&empty, libraries);
    if !logged_floors(&empty, libraries, declared, &empty_paths).is_empty() {
        return None;
    }
    let mut visited = BTreeSet::new();
    let mut chosen = BTreeMap::new();
    search_step(
        workspace,
        &empty,
        libraries,
        declared,
        requested,
        &mut chosen,
        &mut visited,
    )
}

fn search_step(
    workspace: &Workspace,
    base: &Graph<'_>,
    libraries: &Libraries,
    declared: &Declarations,
    requested: Option<(&Id, &Version)>,
    chosen: &mut BTreeMap<Id, Root>,
    visited: &mut BTreeSet<BTreeMap<Id, Root>>,
) -> Option<Selections> {
    if !visited.insert(chosen.clone()) {
        return None;
    }
    let selections: Selections = chosen
        .iter()
        .map(|(id, &root)| {
            (
                id.clone(),
                (root, selection_source(workspace, declared, id, root)),
            )
        })
        .collect();
    let graph = Graph {
        selections: &selections,
        ..*base
    };
    let paths = best_paths(&graph, libraries);
    let all_reqs = requirements(graph.members, libraries, &paths, None);
    let reqs: BTreeMap<Id, Vec<Requirement>> = all_reqs
        .into_iter()
        .filter(|(id, _)| !graph.members.contains_key(id))
        .collect();

    let mut roots_of: BTreeMap<Id, BTreeSet<Root>> = BTreeMap::new();
    let mut open_diamonds: BTreeSet<Id> = BTreeSet::new();
    let mut choices: BTreeMap<Id, Option<Root>> = BTreeMap::new();
    let mut versions_ok: BTreeMap<Id, bool> = BTreeMap::new();

    for (id, edges) in &reqs {
        let roots: BTreeSet<Root> = edges.iter().map(|edge| edge.root).collect();
        if roots.iter().any(|r| !libraries.contains_key(r)) {
            return None;
        }
        let version = requested
            .filter(|(target, _)| *target == id)
            .map(|(_, v)| v);
        let choice = roots
            .iter()
            .filter_map(|root| {
                let actual = &libraries[root].content.version;
                (version.is_none_or(|v| actual == v)
                    && edges.iter().all(|edge| edge.accepts(*root, actual)))
                .then_some((actual, *root))
            })
            .max()
            .map(|(_, root)| root);
        let ok = check_versions(id, edges, libraries, None).is_ok();
        if roots.len() > 1 && !chosen.contains_key(id) {
            open_diamonds.insert(id.clone());
        }
        roots_of.insert(id.clone(), roots);
        choices.insert(id.clone(), choice);
        versions_ok.insert(id.clone(), ok);
    }

    for (id, root) in chosen.iter() {
        let Some(roots) = roots_of.get(id) else {
            return None;
        };
        if roots.len() <= 1 || !roots.contains(root) {
            return None;
        }
    }
    if let Some((req_id, req_ver)) = requested {
        let Some(roots) = roots_of.get(req_id) else {
            return None;
        };
        if !roots
            .iter()
            .any(|root| &libraries[root].content.version == req_ver)
        {
            return None;
        }
    }

    let mut unsatisfied = Vec::new();
    for (id, roots) in &roots_of {
        let version = requested
            .filter(|(target, _)| *target == id)
            .map(|(_, v)| v);
        let ok = versions_ok[id];
        let satisfied = if roots.len() == 1 {
            let only = *roots.first().unwrap();
            ok && !chosen.contains_key(id)
                && version.is_none_or(|v| &libraries[&only].content.version == v)
        } else {
            ok && choices[id].is_some() && chosen.get(id) == choices[id].as_ref()
        };
        if !satisfied {
            unsatisfied.push(id.clone());
        }
    }
    if unsatisfied.is_empty() {
        return Some(selections);
    }

    let mut best_pivot: Option<Vec<(Id, Vec<Root>)>> = None;
    let mut best_cost = usize::MAX;
    for id in &unsatisfied {
        let mut branch_ids = BTreeSet::new();
        for edge in &reqs[id] {
            for ancestor in &edge.path[..edge.path.len().saturating_sub(1)] {
                if open_diamonds.contains(ancestor) {
                    branch_ids.insert(ancestor.clone());
                }
            }
        }
        let no_displacers = branch_ids.is_empty();
        if open_diamonds.contains(id) {
            branch_ids.insert(id.clone());
        }
        let mut moves = Vec::new();
        let mut cost = 0usize;
        for cand_id in branch_ids {
            let mut candidates: Vec<Root> = if no_displacers && cand_id == *id {
                if versions_ok[id] {
                    choices[id].into_iter().collect()
                } else {
                    Vec::new()
                }
            } else {
                let req_ver = requested
                    .filter(|(target, _)| *target == &cand_id)
                    .map(|(_, v)| v);
                let permanent: Vec<&Requirement> = reqs[&cand_id]
                    .iter()
                    .filter(|edge| {
                        edge.path[..edge.path.len().saturating_sub(1)]
                            .iter()
                            .all(|ancestor| !open_diamonds.contains(ancestor))
                    })
                    .collect();
                let mut list: Vec<Root> = roots_of[&cand_id]
                    .iter()
                    .copied()
                    .filter(|root| {
                        let actual = &libraries[root].content.version;
                        req_ver.is_none_or(|v| actual == v)
                            && permanent.iter().all(|edge| edge.accepts(*root, actual))
                    })
                    .collect();
                let preferred = choices[&cand_id].filter(|_| versions_ok[&cand_id]);
                list.sort_by(|a, b| {
                    (preferred == Some(*b))
                        .cmp(&(preferred == Some(*a)))
                        .then_with(|| {
                            libraries[b]
                                .content
                                .version
                                .cmp(&libraries[a].content.version)
                        })
                        .then_with(|| a.cmp(b))
                });
                list
            };
            candidates.dedup();
            cost += candidates.len();
            if !candidates.is_empty() {
                moves.push((cand_id, candidates));
            }
        }
        if cost == 0 {
            return None;
        }
        if cost < best_cost {
            best_cost = cost;
            best_pivot = Some(moves);
            if best_cost == 1 {
                break;
            }
        }
    }

    for (cand_id, roots) in best_pivot? {
        for root in roots {
            chosen.insert(cand_id.clone(), root);
            if let Some(found) = search_step(
                workspace, base, libraries, declared, requested, chosen, visited,
            ) {
                return Some(found);
            }
            chosen.remove(&cand_id);
        }
    }
    None
}

fn logged_floors(
    graph: &Graph<'_>,
    libs: &Libraries,
    declared: &Declarations,
    paths: &Paths,
) -> BTreeSet<Id> {
    let mut work: Vec<Root> = declared
        .iter()
        .filter_map(|(root, (id, source))| {
            (matches!(source, SourceLocation::Registry(_))
                && paths.contains_key(&Node::Published(id.clone(), *root)))
            .then_some(*root)
        })
        .collect();
    let mut seen = BTreeSet::new();
    let mut ids = BTreeSet::new();
    while let Some(root) = work.pop() {
        if !seen.insert(root) {
            continue;
        }
        let Some(lib) = libs.get(&root) else { continue };
        for (id, edge) in lib.content.bindings.values() {
            let Some(recorded) = edge.root() else {
                continue;
            };
            let Node::Published(_, child) = graph.destination(id, recorded) else {
                continue;
            };
            if declared
                .get(&child)
                .is_some_and(|(_, s)| !matches!(s, SourceLocation::Registry(_)))
            {
                continue;
            }
            if matches!(edge, Binding::Floor { .. }) {
                ids.insert(id.clone());
            }
            work.push(child);
        }
    }
    ids
}
