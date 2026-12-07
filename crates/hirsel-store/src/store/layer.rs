//! An image's library objects in two layers. An installed image ships the
//! objects its installation prebuilt in its own `native` store, which a build
//! only reads: the prefix may be read-only, or shared by every user of the
//! machine. An instance it does not ship is compiled into a side of the
//! build's content store named by the image's identity, and read from there
//! by every later build over that image. A read tries the shipped layer, then
//! the user's; every write goes to the user's. Object keys name no path, so
//! one key finds the same object in either layer.
use super::{PACKS, Shared, Store, Trust};
use hirsel_core_ids::ContentHash;
use std::io;
use std::path::Path;
use std::sync::Arc;

impl Store {
    /// The library objects of the image `identity` whose store is `image`,
    /// for a build whose content store is `cas`: the image's shipped objects
    /// under the user's side for it, which alone is written.
    pub fn library(cas: &Path, image: &Path, identity: ContentHash) -> io::Result<Self> {
        let side = ContentHash::of_parts("hirsel.library-side.v1", [&identity.0[..]]);
        Ok(Self::cas(cas)?.side(side).over(image))
    }
    /// This store read under `image`'s shipped objects, which are never
    /// written or collected: a missing directory is an empty layer.
    pub fn over(mut self, image: &Path) -> Self {
        let shipped = image.join(LIBRARY_OBJECTS).join(PACKS);
        self.shipped = Some(Shared::of(shipped, Trust::Product));
        self
    }
    /// Whether `other` reads and writes exactly this store's entries: the
    /// same packs, side and shipped layer.
    pub fn same_entries(&self, other: &Store) -> bool {
        let same = |a: &Option<Arc<Shared>>, b: &Option<Arc<Shared>>| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.origin == other.origin
            && same(&self.own, &other.own)
            && same(&self.shipped, &other.shipped)
    }
}

/// Library objects within an installed image.
pub const LIBRARY_OBJECTS: &str = "native";
