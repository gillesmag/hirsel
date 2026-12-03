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
use std::collections::BTreeMap;
use std::io;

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
    hirsel_guard::in_order_on(pool, bodies, |body: BodyCheck| {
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
    hirsel_core_front::cost_scope!("phase", "driver keys/anchors");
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
fn workers() -> usize {
    #[cfg(test)]
    if let Some(workers) = WORKERS.get() {
        return workers;
    }
    if hirsel_core_front::cost_profiling() {
        return 1;
    }
    hirsel_guard::jobs()
}
