//! A native cleanup symbol is a semantic identity. A stored definition has
//! a second identity: which toolchain, target and optimization compiled it.
//! Only the former chooses the single definition in a final link.
use super::*;
use hirsel_core_ir::source::CleanupObjects;

pub(crate) type Definitions = Vec<(ContentHash, Bare)>;

pub(super) struct Stored<'a> {
    pub store: &'a Store,
    pub environment: ContentHash,
    pub definitions: Definitions,
}
impl<'a> Stored<'a> {
    pub fn new(store: &'a Store, environment: ContentHash, optimized: bool) -> Self {
        let environment = ContentHash::of_parts(
            "hirsel.cleanup-environment.v1",
            [&environment.0[..], &[u8::from(optimized)]],
        );
        Self {
            store,
            environment,
            definitions: vec![],
        }
    }
}
impl CleanupObjects for Stored<'_> {
    fn require(
        &mut self,
        identity: ContentHash,
        build: &mut dyn FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        let key = ContentHash::of_parts(
            "hirsel.cleanup-object.v1",
            [&self.environment.0[..], &identity.0],
        );
        let io = |e: io::Error| e.to_string();
        let bare = match self.store.get_keyed_blob(key).map_err(io)? {
            Some((bare, _)) => bare,
            None => self.store.put_keyed_blob(key, &build()?).map_err(io)?,
        };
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
