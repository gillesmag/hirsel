//! The instance walk's order and its stops (resource limit, PROG-6 `target.unsupported`).
//!
//! The walk is level-synchronous. Every instance of the current frontier is
//! prepared on the job pool, then merged serially in identity order, and the
//! instances the merges read and the walk has not seen form the next frontier.
//! The reached set is the closure of the roots, as any order would find it.
//! The stops that depend on order are taken at admission, in identity order,
//! before the level is prepared: the least identity of the level that would
//! pass the limit, or that a recursive argument chain trips, is the one
//! reported. A parent is the least identity of the earliest level that read
//! the instance, so chains are the same at any job count.
use crate::instances::{InstanceStop, RecipeWalk};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::Identity;
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// One retained dependency path may specialize the same definition with twelve
/// successive changes of argument types. Reordering or repeating its existing
/// arguments spends nothing. Other call paths have independent budgets.
pub(crate) const RECURSIVE_INSTANTIATIONS: usize = 12;

/// How many instances one walk may reach, and the setting that chose that
/// count. A walk whose count is fixed names no setting: changing a setting
/// does not change it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstanceLimit {
    pub count: usize,
    pub setting: Option<&'static str>,
}

impl InstanceLimit {
    /// A count no setting chooses.
    pub const fn fixed(count: usize) -> Self {
        Self {
            count,
            setting: None,
        }
    }
    /// The count `build.native.instance_limit` chose.
    pub const fn native(count: usize) -> Self {
        Self {
            count,
            setting: Some(hirsel_config_schema::launch::NATIVE_INSTANCE_LIMIT.key),
        }
    }
}

/// No instance: a root's parent, or an uncounted definition.
const NONE: u32 = u32::MAX;

/// The walk's dense pool: a `u32` per instance identity and per counted
/// definition, each interned once, and the walk's state indexed by them.
#[derive(Default)]
struct Pool<'a> {
    prior: Option<&'a RecipeWalk>,
    ids: FxHashMap<Arc<Identity>, u32>,
    // Previous row to current pool id. New edges into the old graph
    // and replayed edges must intern a common child exactly once.
    previous: Vec<u32>,
    rows: Vec<u32>,
    /// Only new identities need interning. Prior rows borrow the walk's names.
    identities: Vec<Option<Arc<Identity>>>,
    /// The first instance that read each one, or [`NONE`] for a root.
    parents: Vec<u32>,
    /// The counted definition of each instance, or [`NONE`]: only a generic,
    /// non-glue instance counts towards recursive instantiation.
    definition: Vec<u32>,
    definitions: FxHashMap<DefPath, u32>,
    /// The instances reached in earlier levels, by counted definition.
    by_definition: Vec<u32>,
}

impl Pool<'_> {
    /// `identity`'s id, and whether it is new to the walk.
    fn intern(&mut self, identity: &Identity) -> (u32, bool) {
        if let Some(prior) = self.prior
            && let Some(row) = prior.lookup(identity)
        {
            return self.intern_row(row);
        }
        if let Some(&id) = self.ids.get(identity) {
            return (id, false);
        }
        let id = self.add(identity, NONE);
        let identity = Arc::new(identity.clone());
        self.ids.insert(Arc::clone(&identity), id);
        self.identities[id as usize] = Some(identity);
        (id, true)
    }

    fn intern_row(&mut self, row: u32) -> (u32, bool) {
        let id = self.previous[row as usize];
        if id != NONE {
            return (id, false);
        }
        let prior = self.prior.expect("a prior row has a recipe walk");
        let id = self.add(&prior.entry(row as usize).identity, row);
        self.previous[row as usize] = id;
        (id, true)
    }

    fn add(&mut self, identity: &Identity, row: u32) -> u32 {
        self.rows.push(row);
        let id = u32::try_from(self.identities.len()).expect("fewer than 2^32 instances");
        let counted =
            !identity.closures.is_empty() && !hirsel_core_front::is_glue(&identity.definition);
        let definition = if counted {
            let next = self.by_definition.len() as u32;
            let definition = *self
                .definitions
                .entry(identity.definition.clone())
                .or_insert(next);
            if definition == next {
                self.by_definition.push(0);
            }
            definition
        } else {
            NONE
        };
        self.identities.push(None);
        self.parents.push(NONE);
        self.definition.push(definition);
        id
    }

    fn identity(&self, id: u32) -> &Identity {
        let index = id as usize;
        self.identities[index].as_deref().unwrap_or_else(|| {
            &self
                .prior
                .expect("retained identity")
                .entry(self.rows[index] as usize)
                .identity
        })
    }

    /// `id`'s chain of definitions from its root.
    fn chain(&self, mut id: u32) -> Vec<DefPath> {
        let mut chain = vec![self.identity(id).definition.clone()];
        while let Some(&parent) = self.parents.get(id as usize).filter(|&&p| p != NONE) {
            chain.push(self.identity(parent).definition.clone());
            id = parent;
        }
        chain.reverse();
        chain
    }

    /// Whether `id`'s chain of first parents changes the argument types of its
    /// definition more than [`RECURSIVE_INSTANTIATIONS`] times.
    fn recursive(&self, id: u32) -> bool {
        let key = self.identity(id);
        let mut child = key;
        let mut changes = 0;
        let mut at = id;
        while let Some(&parent) = self.parents.get(at as usize).filter(|&&p| p != NONE) {
            let parent_identity = self.identity(parent);
            if parent_identity.definition == key.definition {
                if child
                    .closures
                    .iter()
                    .any(|arg| !parent_identity.closures.contains(arg))
                {
                    changes += 1;
                    if changes > RECURSIVE_INSTANTIATIONS {
                        return true;
                    }
                }
                child = parent_identity;
            }
            at = parent;
        }
        false
    }
}

/// A stop found by a prepared instance, or a worker that could not start.
enum LevelStop {
    Stop(u32, InstanceStop),
    Spawn(std::io::Error),
}
impl From<std::io::Error> for LevelStop {
    fn from(error: std::io::Error) -> Self {
        Self::Spawn(error)
    }
}

/// The emitter supplies mechanical instance dependencies. In particular, a growing
/// f[T] -> f[List[T]] family stops as a compiler resource outcome, not a language rule.
/// `dependencies` runs on the calling thread, one level at a time, in identity order.
pub fn collect_instances(
    roots: impl IntoIterator<Item = Identity>,
    limit: InstanceLimit,
    mut dependencies: impl FnMut(&Identity) -> Result<Vec<Identity>, InstanceStop>,
) -> Result<Vec<Identity>, InstanceStop> {
    walk(
        roots,
        limit,
        1,
        &mut (),
        None,
        |_, _, _| Ok(None),
        |_, _| Ok(()),
        |_, key, ()| dependencies(key).map(Reads::Fresh),
    )
}

pub(crate) enum Reads {
    Fresh(Vec<Identity>),
    Retained(u32),
}

/// The instances `roots` reach: each is `prepare`d on up to `jobs` workers,
/// reading `state`, then `merge`d with what it prepared into `state`, serially
/// in identity order within its level, giving the instances it reads. The
/// result is sorted.
#[allow(clippy::too_many_arguments)]
pub(crate) fn walk<S: Sync, P: Send>(
    roots: impl IntoIterator<Item = Identity>,
    limit: InstanceLimit,
    jobs: usize,
    state: &mut S,
    prior: Option<&RecipeWalk>,
    reuse: impl Fn(&S, &Identity, u32) -> Result<Option<P>, InstanceStop>,
    prepare: impl Fn(&S, &Identity) -> Result<P, InstanceStop> + Sync,
    mut merge: impl FnMut(&mut S, &Identity, P) -> Result<Reads, InstanceStop>,
) -> Result<Vec<Identity>, InstanceStop> {
    let count = prior.map_or(0, RecipeWalk::len);
    let mut pool = Pool {
        prior,
        previous: vec![NONE; count],
        rows: Vec::with_capacity(count),
        parents: Vec::with_capacity(count),
        definition: Vec::with_capacity(count),
        identities: Vec::with_capacity(count),
        ..Pool::default()
    };
    let mut frontier = Vec::new();
    for root in roots {
        let (id, new) = pool.intern(&root);
        if new {
            frontier.push(id);
        }
    }
    let mut reached = 0usize;
    // Where a stop that an instance's own work raised names its chain.
    let located = |pool: &Pool, id: u32, stop: InstanceStop| match stop {
        InstanceStop::Unsupported(mut stop) => {
            stop.chain = pool.chain(id);
            InstanceStop::Unsupported(stop)
        }
        stop => stop,
    };
    while !frontier.is_empty() {
        // The prior table is already in canonical identity order, including
        // rows whose bodies changed. Compare full names only for new identities.
        frontier.sort_unstable_by(
            |&a, &b| match (pool.rows[a as usize], pool.rows[b as usize]) {
                (NONE, _) | (_, NONE) => pool.identity(a).cmp(pool.identity(b)),
                (left, right) => left.cmp(&right),
            },
        );
        for (index, &id) in frontier.iter().enumerate() {
            if reached + index == limit.count {
                return Err(InstanceStop::Resource {
                    limit,
                    next: pool.identity(id).clone(),
                });
            }
            let definition = pool.definition[id as usize];
            if definition != NONE
                && pool.by_definition[definition as usize] as usize > RECURSIVE_INSTANTIATIONS
                && pool.recursive(id)
            {
                return Err(InstanceStop::RecursiveInstantiation {
                    next: pool.identity(id).clone(),
                });
            }
        }
        // A retained edge needs only a validity check. Queue just the misses,
        // keeping each hit in its frontier slot. If a check fails, earlier
        // misses still have priority over it in the diagnostic order.
        let mut hits = Vec::new();
        let mut keys = Vec::new();
        let mut refusal = None;
        if prior.is_some() {
            hits.reserve(frontier.len());
            for &id in &frontier {
                let row = pool.rows[id as usize];
                let hit = if row == NONE {
                    None
                } else {
                    match reuse(state, pool.identity(id), row) {
                        Ok(hit) => hit,
                        Err(stop) => {
                            refusal = Some((id, stop));
                            break;
                        }
                    }
                };
                if hit.is_none() {
                    keys.push(id);
                }
                hits.push(hit);
            }
        } else {
            keys.extend_from_slice(&frontier);
        }
        let workers = hirsel_guard::Pool {
            threads: jobs,
            stack: hirsel_guard::JOB_STACK,
        };
        let prepared = hirsel_guard::in_order_on(workers, keys, |id| {
            let key = pool.identity(id);
            hirsel_guard::with_memory_context(
                format!("instantiating function {}", key.definition.0.name),
                || prepare(&*state, key).map_err(|stop| LevelStop::Stop(id, stop)),
            )
        });
        let prepared = match prepared {
            Ok(prepared) => prepared,
            // The first failure in identity order: every earlier instance ran.
            Err(LevelStop::Stop(id, stop)) => return Err(located(&pool, id, stop)),
            Err(LevelStop::Spawn(error)) => {
                return Err(InstanceStop::Input {
                    definition: pool.identity(frontier[0]).definition.clone(),
                    message: format!("cannot start an instance walk worker: {error}"),
                });
            }
        };
        if let Some((id, stop)) = refusal {
            return Err(located(&pool, id, stop));
        }
        let mut next = Vec::new();
        let mut prepared = prepared.into_iter();
        let mut hits = hits.into_iter();
        for &id in &frontier {
            let work = hits
                .next()
                .flatten()
                .or_else(|| prepared.next())
                .expect("frontier slot");
            let key = pool.identity(id);
            let reads = hirsel_guard::with_memory_context(
                format!("instantiating function {}", key.definition.0.name),
                || merge(state, key, work),
            )
            .map_err(|stop| located(&pool, id, stop))?;
            let mut discover = |pool: &mut Pool, (child, new): (u32, bool)| {
                if new {
                    pool.parents[child as usize] = id;
                    next.push(child);
                }
            };
            // Only the next frontier is ordered. Edges of this parent can
            // arrive in either order without affecting chains or stops.
            let fresh = match &reads {
                Reads::Fresh(children) => children.as_slice(),
                Reads::Retained(row) => {
                    let prior = prior.expect("retained edges belong to a prior walk");
                    let (local, foreign) = prior.children_of(*row);
                    for &row in local {
                        let found = pool.intern_row(row);
                        discover(&mut pool, found);
                    }
                    foreign
                }
            };
            for read in fresh {
                let found = pool.intern(read);
                discover(&mut pool, found);
            }
        }
        for &id in &frontier {
            let definition = pool.definition[id as usize];
            if definition != NONE {
                pool.by_definition[definition as usize] += 1;
            }
        }
        reached += frontier.len();
        frontier = next;
    }
    let mut reached = Vec::with_capacity(reached);
    if let Some(prior) = prior {
        // Retained identities are already sorted, including after removals.
        for (row, id) in pool.previous.into_iter().enumerate() {
            if id != NONE {
                reached.push(prior.entry(row).identity.clone());
            }
        }
        if pool.ids.is_empty() {
            return Ok(reached);
        }
    }
    drop(pool.ids);
    reached.extend(
        pool.identities
            .into_iter()
            .flatten()
            .map(Arc::unwrap_or_clone),
    );
    reached.sort_unstable();
    Ok(reached)
}

#[cfg(test)]
mod tests {
    use crate::{Driver, Meter, tests::request};
    use hirsel_core_ids::DefPath;

    #[test]
    fn finite_recursive_argument_permutations_remain_reachable() {
        use hirsel_core_ids::ContentHash;
        use hirsel_core_ir::Identity;

        // Rotating fourteen distinct parameters closes the cycle in fourteen steps.
        let mut root = Identity::plain(DefPath::from_full("app@1/main/rotate").unwrap());
        root.closures = (0..14).map(|i| ContentHash([i; 32])).collect();
        let reached = super::collect_instances([root], super::InstanceLimit::fixed(14), |key| {
            let mut next = key.clone();
            next.closures.rotate_left(1);
            Ok(vec![next])
        })
        .unwrap();
        assert_eq!(reached.len(), 14);
    }

    /// The two stops that depend on order name the least identity of the first
    /// level that trips them, at any job count. Two branches from one root trip
    /// in the same level; a stop taken from whichever worker or branch got
    /// there first would name either. Each instance's work takes a different
    /// time, so the workers finish out of identity order.
    #[test]
    fn order_dependent_stops_name_the_least_identity_at_any_job_count() {
        use crate::instances::InstanceStop;
        use hirsel_core_ids::ContentHash;
        use hirsel_core_ir::Identity;

        let path = |name: &str| DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
        let root = Identity::plain(path("root"));
        // `grow[X_d]` reads `grow[X_(d+1)]`; branch `X` is 0xA0, branch `Y` 0x0B.
        let grow = |branch: u8, depth: u8| {
            let mut hash = [0; 32];
            (hash[0], hash[1]) = (branch, depth);
            Identity {
                definition: path("grow"),
                dictionaries: vec![],
                closures: vec![ContentHash(hash)],
            }
        };
        let recursive = |key: &Identity| -> Vec<Identity> {
            if *key == root {
                return vec![grow(0xA0, 0), grow(0x0B, 0)];
            }
            let [branch, depth, ..] = key.closures[0].0;
            vec![grow(branch, depth + 1)]
        };
        // `a<d>` reads `a<d+1>` and `b<d>` reads `b<d+1>`.
        let chained = |key: &Identity| -> Vec<Identity> {
            let name = &key.definition.0.name;
            if name == "root" {
                return vec![Identity::plain(path("a0")), Identity::plain(path("b0"))];
            }
            let depth: u32 = name[1..].parse().unwrap();
            vec![Identity::plain(path(&format!(
                "{}{}",
                &name[..1],
                depth + 1
            )))]
        };
        let run = |limit, jobs, edges: &(dyn Fn(&Identity) -> Vec<Identity> + Sync)| {
            super::walk(
                [root.clone()],
                super::InstanceLimit::fixed(limit),
                jobs,
                &mut (),
                None,
                |_, _, _| Ok(None),
                |_, key| {
                    let wait = key
                        .closures
                        .first()
                        .map_or(key.definition.0.name.len(), |c| {
                            usize::from(c.0[1] % 5) + usize::from(c.0[0] & 3)
                        });
                    std::thread::sleep(std::time::Duration::from_micros(200 * wait as u64));
                    Ok(edges(key))
                },
                |_, _, reads| Ok(super::Reads::Fresh(reads)),
            )
        };
        for jobs in [1, 4] {
            // Level d + 1 holds grow[A0 d] and grow[0B d]. The chain of
            // grow[_ 13] changes the argument of `grow` 13 times, past the
            // limit of 12, in both branches. 0x0B < 0xA0.
            assert_eq!(
                run(1 << 20, jobs, &recursive),
                Err(InstanceStop::RecursiveInstantiation {
                    next: grow(0x0B, 13)
                }),
                "{jobs} jobs"
            );
            // Levels: {root}, {a0, b0}, {a1, b1}, {a2, b2}. Five instances
            // precede level 3: a2, its least, is the sixth and b2 the seventh.
            assert_eq!(
                run(6, jobs, &chained),
                Err(InstanceStop::Resource {
                    limit: super::InstanceLimit::fixed(6),
                    next: Identity::plain(path("b2")),
                }),
                "{jobs} jobs"
            );
        }
    }

    #[test]
    fn growing_recursive_instances_have_a_located_resource_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let source = "\
type Wrap[T] { value: T }
fn grow[T](take x: T, n: u64) -> u64 {
    if n == 0 { n } else { grow(Wrap(value: take x), n - 1) }
}
fn probe(n: u64) -> u64 { grow(n, n) }
";
        let entry = DefPath::from_full("app@1/main/probe").unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request(source, dir.path()), &mut Meter::new(false))
            .unwrap();
        let reached = product
            .reachable(
                &entry,
                crate::InstanceLimit::fixed(crate::native::DEFAULT_INSTANCE_LIMIT),
            )
            .unwrap();
        let [refusal] = reached.resources.as_slice() else {
            panic!("expected one resource refusal, got {:?}", reached.instances);
        };
        assert!(
            refusal.message.contains("recursive instantiation"),
            "{refusal:?}"
        );
        let span = product.source_site(&refusal.primary).unwrap().span;
        assert_eq!(&source[span.start as usize..span.end as usize], "grow");
    }
}
