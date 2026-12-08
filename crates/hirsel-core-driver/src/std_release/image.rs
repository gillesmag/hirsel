//! Walk and partition the fixed roots of an installed release library.
use super::*;
use crate::instances::{InstanceSet, InstanceStop};
use hirsel_core_layout::Target;
use hirsel_core_materialize::Resolver;

struct Row {
    identity: Identity,
    children: Result<Vec<Identity>, InstanceStop>,
    held: bool,
    unit: Option<StagedStdUnit>,
    weight: usize,
}

impl CheckProduct {
    pub(super) fn image_side(
        &self,
        target: Target,
        plain: Vec<Identity>,
        store: &Store,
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
                SIDE_INSTANCE_LIMIT,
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
                        SIDE_INSTANCE_LIMIT,
                        &mut set,
                        None,
                        &mut resolver,
                    );
                    let mut row = Row {
                        identity: id.clone(),
                        children: children.clone(),
                        held: false,
                        unit: None,
                        weight: 0,
                    };
                    if children.is_ok() {
                        let instance = set.get(id);
                        let prepared = (|| -> io::Result<_> {
                            let ir = instance.transient_ir()?;
                            row.held = held::root(&ir, instance.function);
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
            if walk.is_ok() && !rows[index[&root]].held {
                roots.push(root);
            }
        }
        let modules = partition(&roots, &rows, &index);
        let units: BTreeMap<_, _> = modules
            .iter()
            .flat_map(|m| &m.reached)
            .filter_map(|id| {
                let row = &mut rows[index[id]];
                row.unit.take().map(|unit| (id.clone(), unit))
            })
            .collect();
        let files = named_rows(units.values().flat_map(|u| &u.files), &files)?;
        Ok((
            SideUnits {
                roots,
                units,
                files,
            },
            modules,
        ))
    }
}

/// A fixed function is callable across modules through its exported symbol.
fn partition(
    roots: &[Identity],
    rows: &[Row],
    index: &BTreeMap<Identity, usize>,
) -> Vec<ModuleRoots> {
    // Limit optimizer input, not reachability. A single larger closure still
    // gets every body it needs, in its own module.
    const CORE_INSTRUCTIONS: usize = 25_000;
    let fixed: BTreeSet<_> = roots.iter().map(|root| index[root]).collect();
    let mut group = ModuleRoots::default();
    let mut reached = BTreeSet::new();
    let mut weight = 0;
    let mut modules = Vec::new();
    for root in roots {
        let start = index[root];
        let mut closure = BTreeSet::new();
        let mut todo = vec![start];
        while let Some(i) = todo.pop() {
            if i != start && fixed.contains(&i) || !closure.insert(i) {
                continue;
            }
            todo.extend(
                rows[i]
                    .children
                    .as_ref()
                    .expect("completed root walk")
                    .iter()
                    .map(|id| index[id]),
            );
        }
        let sum = |set: &BTreeSet<usize>, covered: &BTreeSet<usize>| {
            set.difference(covered)
                .map(|&i| rows[i].weight)
                .sum::<usize>()
        };
        let mut added = sum(&closure, &reached);
        if let Some(first) = group.roots.first()
            && (first.definition.0.package != root.definition.0.package
                || weight + added > CORE_INSTRUCTIONS)
        {
            modules.push(std::mem::take(&mut group));
            reached.clear();
            weight = 0;
            added = sum(&closure, &reached);
        }
        weight += added;
        for i in closure {
            if reached.insert(i) {
                group.reached.insert(rows[i].identity.clone());
            }
        }
        group.roots.push(root.clone());
    }
    if !group.roots.is_empty() {
        modules.push(group);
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
