//! The bodies a request checks. Once signatures and layouts are resolved, each
//! body is checked from them and its own item alone (LANG-8), so the bodies are
//! checked side by side on the `HIRSEL_JOBS` pool and their results kept in
//! schedule order.
use crate::{
    ContentHash, DefinitionKey, DefinitionProduct, Incomplete, ItemAt, Store, check_index,
};
use hirsel_core_front::{CoreCheck, Emitter, Program};
use hirsel_core_ids::{DefPath, published};
use hirsel_core_resolve::Site;
use hirsel_core_syntax::Span;
use std::collections::{BTreeMap, BTreeSet};
use std::{io, sync::Arc};

/// A body the request checks: its function, its key, the key pointer a
/// lookup already hashed, whether its resolution was refused past a resource
/// limit, and whether it is one copy of a duplicate definition (LANG-7).
pub(crate) struct BodyCheck {
    pub(crate) f: usize,
    pub(crate) key: DefinitionKey,
    pub(crate) key_hash: ContentHash,
    pub(crate) pointer: Option<ContentHash>,
    pub(crate) refused: bool,
    pub(crate) duplicated: bool,
}

pub(super) struct Lookup<'a> {
    pub(super) program: &'a Program<'a>,
    pub(super) keys: &'a crate::reuse::Keys,
    pub(super) resolutions: &'a [Vec<Arc<crate::Resolution>>],
    pub(super) prior: &'a check_index::ProgramIndex,
    pub(super) definitions: &'a BTreeMap<DefPath, Arc<DefinitionProduct>>,
    pub(super) rows: &'a BTreeMap<DefPath, check_index::Row>,
    pub(super) store: &'a Store,
    pub(super) duplicated: &'a BTreeSet<&'a DefPath>,
    pub(super) same_shape: bool,
    pub(super) verify_ir: bool,
}

type LookupResult = (BodyCheck, Option<Arc<DefinitionProduct>>);

impl Lookup<'_> {
    /// Prepare keys and read records in parallel. The caller applies editor
    /// hits and publishes rows in the returned schedule order.
    pub(super) fn bodies<const MEASURE: bool>(
        &self,
        scheduled: impl Iterator<Item = usize>,
        threads: usize,
        meter: &mut crate::Meter,
    ) -> io::Result<Vec<LookupResult>> {
        let _phase = hirsel_meter::trace::span("body key lookup");
        let ids: Vec<_> = scheduled
            .filter(|&f| self.program.fns[f].body.is_some())
            .collect();
        if threads <= 1 || ids.len() <= 1 {
            let mut scratch = crate::reuse::BodyKeyScratch::default();
            return ids
                .into_iter()
                .map(|f| self.read::<MEASURE>(f, &mut scratch, Some(meter)))
                .collect();
        }
        let chunk = ids.len().div_ceil(threads.saturating_mul(4));
        let groups = hirsel_guard::in_order_on(
            hirsel_guard::Pool {
                threads,
                stack: hirsel_guard::JOB_STACK,
            },
            ids.chunks(chunk).collect(),
            |group| {
                let mut scratch = crate::reuse::BodyKeyScratch::default();
                group
                    .iter()
                    .map(|&f| {
                        hirsel_core_ids::published::catch_io(|| {
                            self.read::<false>(f, &mut scratch, None)
                        })
                    })
                    .collect::<io::Result<Vec<_>>>()
            },
        )?;
        Ok(groups.into_iter().flatten().collect())
    }

    fn read<const MEASURE: bool>(
        &self,
        f: usize,
        scratch: &mut crate::reuse::BodyKeyScratch,
        meter: Option<&mut crate::Meter>,
    ) -> io::Result<LookupResult> {
        let p = self.program;
        let fd = &p.fns[f];
        let module = &p.modules[fd.at.module as usize];
        let resolution = &self.resolutions[fd.at.module as usize][fd.at.item as usize];
        let duplicated = self.duplicated.contains(&fd.path);
        let recorded = if self.same_shape && !duplicated {
            let source = self.keys.body_source(
                p.index,
                &fd.path,
                module,
                fd.at.item,
                module.syntax.item(fd.at.item as usize),
            )?;
            crate::body::recorded_definition(
                self.store,
                self.prior,
                &fd.path,
                source,
                self.definitions.get(&fd.path).zip(self.rows.get(&fd.path)),
                self.verify_ir,
            )?
        } else {
            None
        };
        let (key, key_hash) = match &recorded {
            Some((product, hash)) => (product.key.clone(), *hash),
            None => {
                let mut derive = || {
                    self.keys
                        .for_body(p.index, &fd.path, module, fd.at.item, resolution, scratch)
                };
                let mut key = if MEASURE {
                    meter.unwrap().measure("body keys/for_body", derive)?
                } else {
                    derive()?
                };
                // The entry's waits policy affects only the selected body.
                if p.entry.as_ref() == Some(&fd.path) {
                    key.environment = ContentHash::of_parts(
                        "hirsel.entry-policy.v1",
                        [&crate::encode(&p.entry)?[..], &key.environment.0],
                    );
                }
                let hash = check_index::key_hash(&key)?;
                (key, hash)
            }
        };
        // Duplicate definitions share a path and are always checked.
        let mut pointer = None;
        let cached = if duplicated {
            None
        } else if let Some((product, _)) = recorded {
            Some(product)
        } else if !self.verify_ir
            && let Some(product) = self
                .definitions
                .get(&fd.path)
                .filter(|p| p.key == key && !p.is_damaged())
        {
            Some(Arc::clone(product))
        } else {
            crate::body::prior_definition(
                self.store,
                self.prior,
                &fd.path,
                &key,
                key_hash,
                &mut pointer,
                self.verify_ir,
            )?
            .map(Arc::new)
        };
        Ok((
            BodyCheck {
                f,
                key,
                key_hash,
                pointer,
                refused: resolution.resource_refusal.is_some(),
                duplicated,
            },
            cached,
        ))
    }
}

/// A checked body: its product, its key, the types an editor asked for, and
/// the key pointer of its published record, which a copy of a duplicate
/// definition lacks until the last copy is known.
pub(crate) struct Checked {
    pub(crate) product: DefinitionProduct,
    pub(crate) key_hash: ContentHash,
    pub(crate) types: Option<Vec<(Span, String, Option<DefPath>)>>,
    pub(crate) pointer: Option<ContentHash>,
}

/// Check and lower each body of `bodies` side by side, in the order given.
/// Each worker writes a body's record as the body is done and drops its
/// module, so no more modules are held at once than there are workers.
pub(crate) fn check(
    p: &Program,
    store: &Store,
    editing: bool,
    anchors: &published::Map<ItemAt, DefPath>,
    bodies: Vec<BodyCheck>,
) -> io::Result<Vec<Checked>> {
    let pool = hirsel_guard::Pool {
        threads: workers(),
        stack: hirsel_guard::JOB_STACK,
    };
    #[cfg(test)]
    let rendezvous = laws::RENDEZVOUS.with_borrow(Clone::clone);
    use hirsel_core_ids::ice::{self, Phase};
    let parent = ice::Parent::capture();
    hirsel_guard::in_order_on(pool, bodies, |body: BodyCheck| {
        let _request = parent.enter();
        #[cfg(test)]
        if let Some(rendezvous) = &rendezvous {
            rendezvous.arrive(body.f);
        }
        thread_local! {
            static EMITTER: std::cell::RefCell<Emitter> = std::cell::RefCell::new(Emitter::new());
        }
        let fd = &p.fns[body.f];
        let (product, types, pointer) = EMITTER.with_borrow_mut(|emitter| {
            let (check, types) = match (editing, body.refused) {
                (_, true) => (CoreCheck::default(), None),
                (true, false) => {
                    let (check, types) = p.check_lower_editor(body.f, emitter);
                    (check, Some(types))
                }
                (false, false) => (p.check_lower(body.f, emitter), None),
            };
            let _ice = ice::enter(Phase::Ir, Some(&fd.path));
            emitter.seal();
            let incomplete: Vec<Incomplete> = check
                .gaps
                .iter()
                .map(|g| Incomplete {
                    primary: g.site,
                    causal: vec![],
                    message: g.what.into(),
                })
                .collect();
            let anchors = capture_anchors(anchors, &check, &incomplete);
            if body.duplicated {
                let module = emitter.take_module_and_reset();
                let product = DefinitionProduct::fresh(
                    fd.path.clone(),
                    check,
                    module,
                    body.key,
                    anchors,
                    incomplete,
                );
                Ok::<_, io::Error>((product, types, None))
            } else {
                let product = DefinitionProduct::fresh_published(
                    fd.path.clone(),
                    check,
                    &emitter.module,
                    body.key,
                    anchors,
                    incomplete,
                    store,
                );
                emitter.clear_module_and_reset();
                let product = product?;
                let pointer = body
                    .pointer
                    .map_or_else(|| check_index::key_pointer(&fd.path, body.key_hash), Ok)?;
                Ok((product, types, Some(pointer)))
            }
        })?;
        Ok(Checked {
            product,
            key_hash: body.key_hash,
            types,
            pointer,
        })
    })
}

/// The anchors `check`'s and `incomplete`'s sites name, of `anchors`
/// ([`crate::reuse::Keys::anchors`]).
pub(crate) fn capture_anchors(
    anchors: &published::Map<ItemAt, DefPath>,
    check: &CoreCheck,
    incomplete: &[Incomplete],
) -> BTreeMap<ItemAt, DefPath> {
    hirsel_core_ids::cost_scope!("phase", "driver keys/anchors");
    let mut captured = BTreeMap::new();
    let mut capture = |site: &Site| {
        let Some(at) = crate::item_at(site) else {
            return;
        };
        if !captured.contains_key(&at)
            && let Some(path) = anchors.get(&at)
        {
            captured.insert(at, path.clone());
        }
    };
    crate::body::visit_head_sites(check, incomplete, &mut capture);
    captured
}

#[cfg(test)]
#[path = "body_pool_laws.rs"]
mod laws;

#[cfg(test)]
std::thread_local! {
    /// The body workers in place of [`hirsel_guard::jobs`]: a law checks
    /// one request at two widths in one process.
    pub(crate) static WORKERS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The threads a request checks its bodies on: `HIRSEL_JOBS`, or the calling
/// thread alone while an instruction profile counts it.
pub(super) fn workers() -> usize {
    #[cfg(test)]
    if let Some(workers) = WORKERS.get() {
        return workers;
    }
    if hirsel_core_ids::cost_profiling() {
        return 1;
    }
    hirsel_guard::jobs()
}
