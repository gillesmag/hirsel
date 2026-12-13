//! Walk and partition the fixed roots of an installed release library.
use super::*;
use crate::instances::{InstanceSet, InstanceStop};
use hirsel_core_layout::Target;
use hirsel_core_materialize::Resolver;

struct Row {
    identity: Identity,
    children: Result<Vec<Identity>, InstanceStop>,
    held: bool,
    place_boundary: bool,
    has_body: bool,
    unit: Option<StagedStdUnit>,
    weight: usize,
}

impl CheckProduct {
    pub(super) fn image_side(
        &self,
        target: Target,
        plain: Vec<Identity>,
        store: &Store,
        packed_library: bool,
    ) -> Result<(SideUnits<StagedStdUnit>, Vec<ModuleRoots>), NativeStop> {
        let spool = super::super::object_product::Spool::new(store);
        let image = self.image.as_ref().expect("prebuild of an image");
        let definitions: Vec<_> = image.directory()?.definitions.keys().cloned().collect();
        let map = self.native_sources(&definitions)?;
        let files = super::super::recipe_build::source_rows(&map)?;
        let positions = map.positions();
        let mut reader = self.prebuild_batch(image);
        let mut resolver = Resolver::default();
        let mut index = BTreeMap::<Identity, usize>::new();
        let mut rows = Vec::<Row>::new();
        let mut roots = Vec::new();
        for root in plain {
            let mut failed = None;
            let walk = crate::instance_walk::collect_instances(
                [root.clone()],
                crate::InstanceLimit::fixed(SIDE_INSTANCE_LIMIT),
                |id| {
                    if let Some(&row) = index.get(id) {
                        return rows[row].children.clone();
                    }
                    if rows.len().is_multiple_of(64) {
                        reader = self.prebuild_batch(image);
                    }
                    let mut set = InstanceSet::compact().for_target(Some(target));
                    let children = reader.instance_step(
                        id,
                        crate::InstanceLimit::fixed(SIDE_INSTANCE_LIMIT),
                        &mut set,
                        None,
                        &mut resolver,
                    );
                    let mut row = Row {
                        identity: id.clone(),
                        children: children.clone(),
                        held: false,
                        place_boundary: false,
                        has_body: false,
                        unit: None,
                        weight: 0,
                    };
                    if children.is_ok() {
                        let instance = set.get(id);
                        let prepared = (|| -> io::Result<_> {
                            let ir = instance.transient_ir()?;
                            row.held = held::root(&ir, instance.function);
                            row.has_body = ir.functions[instance.function.index()].body.is_some();
                            row.place_boundary = packed_library
                                && (ir
                                    .functions
                                    .iter()
                                    .any(|f| f.pack_export && f.body.is_some())
                                    || crate::placement::runner_member(
                                        &id.definition,
                                        "prepare_preflight",
                                        true,
                                    ));
                            row.weight = ir
                                .functions
                                .iter()
                                .filter_map(|f| f.body.as_ref())
                                .map(|b| b.insts.len())
                                .sum();
                            super::super::recipe_build::prepare_std_unit(
                                instance, &positions, &spool,
                            )
                        })();
                        match prepared {
                            Ok(unit) => row.unit = Some(unit),
                            Err(error) => {
                                failed = Some(error);
                                return Err(InstanceStop::OutsideReached(id.definition.clone()));
                            }
                        }
                    }
                    index.insert(id.clone(), rows.len());
                    rows.push(row);
                    children
                },
            );
            if let Some(error) = failed {
                return Err(error.into());
            }
            // Incomplete or unsupported walks have no fixed code. A program
            // that actually reaches one checks its own full closure.
            if let Ok(reached) = walk
                && !rows[index[&root]].held
                && (!packed_library || reached.iter().all(|id| !rows[index[id]].place_boundary))
            {
                roots.push(root);
            }
        }
        let modules = partition(&roots, &rows, &index, packed_library);
        let units: BTreeMap<_, _> = modules
            .iter()
            .flat_map(|m| &m.reached)
            .filter_map(|id| {
                let row = &mut rows[index[id]];
                row.unit.take().map(|unit| (id.clone(), unit))
            })
            .collect();
        let dependencies = packed_library.then(|| {
            let ordinals: BTreeMap<_, _> = units
                .keys()
                .enumerate()
                .map(|(i, id)| (id, u32::try_from(i).expect("bounded release instances")))
                .collect();
            units
                .keys()
                .map(|id| {
                    let mut children: Vec<_> = rows[index[id]]
                        .children
                        .as_ref()
                        .expect("completed root walk")
                        .iter()
                        .map(|child| ordinals[child])
                        .collect();
                    children.sort_unstable();
                    children.dedup();
                    children
                })
                .collect()
        });
        let files = named_rows(units.values().flat_map(|u| &u.files), &files)?;
        Ok((
            SideUnits {
                roots,
                units,
                files,
                dependencies,
            },
            modules,
        ))
    }
}

/// Limit optimizer input, not reachability. A single larger closure still
/// gets every body it needs, in its own module.
const CORE_INSTRUCTIONS: usize = 25_000;
/// Deferred (`lends == false`) packed library modules run the bounded
/// `LargePartition` pipeline (no general O3 inliner), so larger chunks stay
/// well within memory limits while cutting module count and duplication.
const DEFERRED_CORE_INSTRUCTIONS: usize = 60_000;

/// Pack `items` into module chunks of at most `max_instructions` CoreIR
/// instructions, stopping each root's closure walk at any node in `stop`.
fn pack_chunks(
    items: &[usize],
    rows: &[Row],
    edges: &[Vec<usize>],
    stop: &[bool],
    split_package: bool,
    max_instructions: usize,
) -> Vec<(Vec<usize>, Vec<usize>)> {
    let n = rows.len();
    let mut seen = vec![0u32; n];
    let mut epoch = 0u32;
    let mut chunk_seen = vec![0u32; n];
    let mut chunk_epoch = 1u32;
    let mut closure = Vec::new();
    let mut todo = Vec::new();
    let mut group_roots = Vec::<usize>::new();
    let mut reached = Vec::<usize>::new();
    let mut weight = 0usize;
    let mut chunks = Vec::new();
    for &start in items {
        epoch += 1;
        closure.clear();
        todo.push(start);
        while let Some(i) = todo.pop() {
            if (i != start && stop[i]) || seen[i] == epoch {
                continue;
            }
            seen[i] = epoch;
            closure.push(i);
            todo.extend_from_slice(&edges[i]);
        }
        let mut added: usize = closure
            .iter()
            .filter(|&&i| chunk_seen[i] != chunk_epoch)
            .map(|&i| rows[i].weight)
            .sum();
        if let Some(&first) = group_roots.first()
            && ((split_package
                && rows[first].identity.definition.0.package
                    != rows[start].identity.definition.0.package)
                || weight + added > max_instructions)
        {
            chunks.push((
                std::mem::take(&mut group_roots),
                std::mem::take(&mut reached),
            ));
            chunk_epoch += 1;
            weight = 0;
            added = closure.iter().map(|&i| rows[i].weight).sum();
        }
        weight += added;
        for &i in &closure {
            if chunk_seen[i] != chunk_epoch {
                chunk_seen[i] = chunk_epoch;
                reached.push(i);
            }
        }
        group_roots.push(start);
    }
    if !group_roots.is_empty() {
        chunks.push((group_roots, reached));
    }
    chunks
}

/// Partition non-lending packed library roots (`runner@1`/`store@1`) and
/// promote any non-root, non-held helper reached by more than one chunk into a
/// single shared internal root so it is compiled once under [`SHARED_NAMESPACE`].
fn partition_deferred(
    fixed: &[bool],
    deferred: &[usize],
    rows: &[Row],
    edges: &[Vec<usize>],
    max_instructions: usize,
) -> Vec<ModuleRoots> {
    if deferred.is_empty() {
        return Vec::new();
    }
    let n = rows.len();
    let mut shared = vec![false; n];
    let mut stop = fixed.to_vec();
    let mut shared_items = Vec::new();
    let mut counts = vec![0u32; n];
    let mut caller_counts = vec![0u32; n];
    let mut caller_epoch = vec![0u32; n];
    let mut pass = 0u32;
    loop {
        pass += 1;
        shared_items.clear();
        for (i, &is_shared) in shared.iter().enumerate() {
            if is_shared {
                shared_items.push(i);
            }
        }
        let root_chunks = pack_chunks(deferred, rows, edges, &stop, true, max_instructions);
        let shared_chunks = pack_chunks(&shared_items, rows, edges, &stop, false, max_instructions);
        counts.fill(0);
        for (_, chunk_reached) in root_chunks.iter().chain(&shared_chunks) {
            for &node in chunk_reached {
                if !stop[node] && rows[node].has_body && !rows[node].held {
                    counts[node] += 1;
                }
            }
        }
        let mut has_duplicated = false;
        for &count in &counts {
            if count > 1 {
                has_duplicated = true;
                break;
            }
        }
        if !has_duplicated {
            let mut modules = Vec::with_capacity(root_chunks.len() + shared_chunks.len());
            for (chunk_roots, chunk_reached) in root_chunks {
                modules.push(ModuleRoots {
                    roots: chunk_roots
                        .into_iter()
                        .map(|i| rows[i].identity.clone())
                        .collect(),
                    shared: Vec::new(),
                    reached: chunk_reached
                        .into_iter()
                        .map(|i| rows[i].identity.clone())
                        .collect(),
                    lends: false,
                });
            }
            for (chunk_shared, chunk_reached) in shared_chunks {
                modules.push(ModuleRoots {
                    roots: Vec::new(),
                    shared: chunk_shared
                        .into_iter()
                        .map(|i| rows[i].identity.clone())
                        .collect(),
                    reached: chunk_reached
                        .into_iter()
                        .map(|i| rows[i].identity.clone())
                        .collect(),
                    lends: false,
                });
            }
            return modules;
        }
        // Promote the entry frontier and merge points of duplicated helpers first
        // so helpers reached exclusively behind one promoted shared helper stay
        // private inside that shared helper's own chunk. After 4 frontier passes,
        // promote any remaining duplicated helpers directly to guarantee fast exit.
        let mut promoted = 0usize;
        if pass <= 4 {
            caller_counts.fill(0);
            for (_, chunk_reached) in root_chunks.iter().chain(&shared_chunks) {
                for &caller in chunk_reached {
                    if caller_epoch[caller] == pass {
                        continue;
                    }
                    caller_epoch[caller] = pass;
                    let caller_dup = counts[caller] > 1;
                    for &target in &edges[caller] {
                        if counts[target] <= 1 {
                            continue;
                        }
                        if !caller_dup {
                            if !shared[target] {
                                shared[target] = true;
                                stop[target] = true;
                                promoted += 1;
                            }
                        } else {
                            caller_counts[target] += 1;
                            if caller_counts[target] >= 2 && !shared[target] {
                                shared[target] = true;
                                stop[target] = true;
                                promoted += 1;
                            }
                        }
                    }
                }
            }
        }
        if promoted == 0 {
            for (node, &count) in counts.iter().enumerate() {
                if count > 1 && !shared[node] {
                    shared[node] = true;
                    stop[node] = true;
                }
            }
        }
    }
}

/// A fixed function is callable across modules through its exported symbol.
fn partition(
    roots: &[Identity],
    rows: &[Row],
    index: &BTreeMap<Identity, usize>,
    packed_library: bool,
) -> Vec<ModuleRoots> {
    partition_with_limits(
        roots,
        rows,
        index,
        packed_library,
        CORE_INSTRUCTIONS,
        DEFERRED_CORE_INSTRUCTIONS,
    )
}

fn partition_with_limits(
    roots: &[Identity],
    rows: &[Row],
    index: &BTreeMap<Identity, usize>,
    packed_library: bool,
    lending_limit: usize,
    deferred_limit: usize,
) -> Vec<ModuleRoots> {
    let edges: Vec<Vec<usize>> = rows
        .iter()
        .map(|row| match &row.children {
            Ok(children) => children.iter().map(|id| index[id]).collect(),
            Err(_) => Vec::new(),
        })
        .collect();
    let mut fixed = vec![false; rows.len()];
    for root in roots {
        fixed[index[root]] = true;
    }
    let mut modules = Vec::new();
    if !packed_library {
        let all: Vec<usize> = roots.iter().map(|root| index[root]).collect();
        for (chunk_roots, chunk_reached) in
            pack_chunks(&all, rows, &edges, &fixed, true, lending_limit)
        {
            modules.push(ModuleRoots {
                roots: chunk_roots
                    .into_iter()
                    .map(|i| rows[i].identity.clone())
                    .collect(),
                shared: Vec::new(),
                reached: chunk_reached
                    .into_iter()
                    .map(|i| rows[i].identity.clone())
                    .collect(),
                lends: true,
            });
        }
    } else {
        let lending: Vec<usize> = roots
            .iter()
            .filter(|root| library(&root.definition))
            .map(|root| index[root])
            .collect();
        let deferred: Vec<usize> = roots
            .iter()
            .filter(|root| !library(&root.definition))
            .map(|root| index[root])
            .collect();
        for (chunk_roots, chunk_reached) in
            pack_chunks(&lending, rows, &edges, &fixed, true, lending_limit)
        {
            modules.push(ModuleRoots {
                roots: chunk_roots
                    .into_iter()
                    .map(|i| rows[i].identity.clone())
                    .collect(),
                shared: Vec::new(),
                reached: chunk_reached
                    .into_iter()
                    .map(|i| rows[i].identity.clone())
                    .collect(),
                lends: true,
            });
        }
        modules.extend(partition_deferred(
            &fixed,
            &deferred,
            rows,
            &edges,
            deferred_limit,
        ));
    }
    // Optimize the largest module before allocating the side's accumulated
    // lending and export records. Ties keep their identity order.
    modules.sort_by_cached_key(|module| {
        std::cmp::Reverse(
            module
                .reached
                .iter()
                .map(|id| rows[index[id]].weight)
                .sum::<usize>(),
        )
    });
    modules
}

#[cfg(test)]
mod partition_laws {
    use super::*;

    fn id(full: &str) -> Identity {
        Identity::plain(DefPath::from_full(full).unwrap())
    }

    fn row(full: &str, children: &[&str], weight: usize) -> Row {
        Row {
            identity: id(full),
            children: Ok(children.iter().map(|c| id(c)).collect()),
            held: false,
            place_boundary: false,
            has_body: true,
            unit: None,
            weight,
        }
    }

    #[test]
    fn deferred_packed_partition_promotes_shared_internal_helpers_once() {
        let rows = vec![
            row("core@1/base/len", &["core@1/base/shared_leaf"], 10),
            row("runner@1/mod/r1", &["runner@1/mod/priv_a"], 60),
            row("runner@1/mod/r2", &["runner@1/mod/priv_b"], 60),
            row("store@1/mod/s1", &["store@1/mod/priv_c"], 60),
            row("runner@1/mod/priv_a", &["core@1/base/shared_entry"], 20),
            row("runner@1/mod/priv_b", &["core@1/base/shared_entry"], 20),
            row("store@1/mod/priv_c", &["core@1/base/shared_leaf"], 20),
            row("core@1/base/shared_entry", &["core@1/base/shared_leaf"], 30),
            row("core@1/base/shared_leaf", &[], 15),
        ];
        let index: BTreeMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.identity.clone(), i))
            .collect();
        let roots = vec![
            id("core@1/base/len"),
            id("runner@1/mod/r1"),
            id("runner@1/mod/r2"),
            id("store@1/mod/s1"),
        ];
        // Tight budget forces r1, r2, s1 into separate chunks.
        let modules = partition_with_limits(&roots, &rows, &index, true, 100, 100);
        let lending: Vec<_> = modules.iter().filter(|m| m.lends).collect();
        let deferred: Vec<_> = modules.iter().filter(|m| !m.lends).collect();
        assert_eq!(lending.len(), 1);
        assert!(lending[0].shared.is_empty());
        assert_eq!(lending[0].roots, vec![id("core@1/base/len")]);

        // Every non-root helper appears in at most one deferred module.
        let mut counts = BTreeMap::<Identity, usize>::new();
        let mut promoted = BTreeSet::new();
        for module in &deferred {
            promoted.extend(module.shared.iter().cloned());
            for item in &module.reached {
                *counts.entry(item.clone()).or_default() += 1;
            }
        }
        assert!(promoted.contains(&id("core@1/base/shared_entry")));
        assert!(promoted.contains(&id("core@1/base/shared_leaf")));
        assert!(!promoted.contains(&id("runner@1/mod/priv_a")));
        assert!(!promoted.contains(&id("runner@1/mod/priv_b")));
        assert!(!promoted.contains(&id("store@1/mod/priv_c")));
        for (item, count) in counts {
            assert_eq!(
                count, 1,
                "deferred helper {} was duplicated across {count} modules",
                item.definition
            );
        }
    }
}
