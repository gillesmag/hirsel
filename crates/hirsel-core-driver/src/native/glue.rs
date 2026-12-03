//! A native cleanup symbol is a semantic identity. A stored definition has
//! a second identity: which toolchain, target and optimization compiled it.
//! Only the former chooses the single definition in a final link.
use super::*;
use hirsel_core_ir::source::CleanupObjects;

pub(crate) type Definitions = Vec<(ContentHash, Bare)>;

/// Per-worker batch cache of cleanup object keys already ensured in the
/// request or library store, avoiding repeated store lock/checksum lookups
/// for common cleanup glues across instances in the same worker batch.
#[derive(Default)]
pub(super) struct BatchCache([rustc_hash::FxHashMap<ContentHash, Bare>; 2]);

impl BatchCache {
    pub fn slot(
        &mut self,
        location: crate::instances::Location,
    ) -> &mut rustc_hash::FxHashMap<ContentHash, Bare> {
        match location {
            crate::instances::Location::Request => &mut self.0[0],
            crate::instances::Location::Library => &mut self.0[1],
        }
    }
}

pub(super) struct Stored<'a> {
    pub store: &'a Store,
    pub environment: ContentHash,
    pub definitions: Definitions,
    batch: Option<&'a mut rustc_hash::FxHashMap<ContentHash, Bare>>,
}
impl<'a> Stored<'a> {
    pub fn new(store: &'a Store, environment: ContentHash, optimized: bool) -> Self {
        Self {
            store,
            environment: cleanup_environment(environment, optimized),
            definitions: vec![],
            batch: None,
        }
    }

    pub fn with_batch(
        store: &'a Store,
        environment: ContentHash,
        optimized: bool,
        batch: &'a mut rustc_hash::FxHashMap<ContentHash, Bare>,
    ) -> Self {
        Self {
            store,
            environment: cleanup_environment(environment, optimized),
            definitions: vec![],
            batch: Some(batch),
        }
    }
}

fn cleanup_environment(environment: ContentHash, optimized: bool) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.cleanup-environment.v1",
        [&environment.0[..], &[u8::from(optimized)]],
    )
}

fn object_key(cleanup_environment: ContentHash, identity: ContentHash) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.cleanup-object.v1",
        [&cleanup_environment.0[..], &identity.0],
    )
}

/// The content store key of cleanup `identity` compiled in `environment`,
/// optimized or not.
pub(crate) fn cleanup_key(
    environment: ContentHash,
    optimized: bool,
    identity: ContentHash,
) -> ContentHash {
    object_key(cleanup_environment(environment, optimized), identity)
}
impl CleanupObjects for Stored<'_> {
    fn require(
        &mut self,
        identity: ContentHash,
        build: &mut dyn FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        let key = object_key(self.environment, identity);
        if let Some(bare) = self
            .batch
            .as_deref()
            .and_then(|cache| cache.get(&key).copied())
        {
            self.definitions.push((identity, bare));
            return Ok(());
        }
        let io = |e: io::Error| e.to_string();
        let bare = match self.store.get_keyed_blob(key).map_err(io)? {
            Some((bare, _)) => bare,
            None => self.store.put_keyed_blob(key, &build()?).map_err(io)?,
        };
        if let Some(cache) = self.batch.as_deref_mut() {
            cache.insert(key, bare);
        }
        self.definitions.push((identity, bare));
        Ok(())
    }
}

/// Extra definitions needed by transient adapters. Entries with no bytes
/// already have a producer among this image's stored objects.
#[derive(Default)]
pub(super) struct Transient(pub BTreeMap<ContentHash, Option<Vec<u8>>>);
impl CleanupObjects for Transient {
    fn require(
        &mut self,
        identity: ContentHash,
        build: &mut dyn FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        if let std::collections::btree_map::Entry::Vacant(slot) = self.0.entry(identity) {
            slot.insert(Some(build()?));
        }
        Ok(())
    }
}

/// Gather over the whole image, not per export, store or image-prelink
/// partition. Keep the importing instance for damaged-blob recovery.
pub(super) fn collect(objects: &[ObjectProduct]) -> BTreeMap<ContentHash, ObjectProduct> {
    let mut unique = BTreeMap::new();
    for owner in objects {
        for &(plan, blob) in &owner.definitions {
            unique.entry(plan).or_insert_with(|| {
                ObjectProduct::stored(
                    owner.instance.clone(),
                    plan,
                    owner.store.as_ref().expect("stored definitions"),
                    blob,
                    None,
                )
            });
        }
    }
    unique
}
