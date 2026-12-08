//! An image's library objects in two layers. An installed image ships the
//! objects its installation prebuilt in its own `native` store, which a build
//! only reads: the prefix may be read-only, or shared by every user of the
//! machine. An instance it does not ship is compiled into a side of the
//! build's content store named by the image's identity, and read from there
//! by every later build over that image. A read tries the shipped layer, then
//! the user's; every write goes to the user's. Object keys name no path, so
//! one key finds the same object in either layer.
use super::{Entry, PACKS, Shared, Store, Trust, hpack};
use hirsel_core_ids::ContentHash;
use std::io;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub(super) enum Shipped {
    Product(Arc<Shared>),
    Signed(Arc<hpack::SignedFile>, ContentHash),
}

impl Shipped {
    pub(super) fn contains(&self, kind: u8, key: ContentHash) -> io::Result<bool> {
        match self {
            Self::Product(store) => {
                store.with(|packs| packs.has_entry((kind, key.0), hpack::LOCAL))
            }
            Self::Signed(pack, scope) => Ok(pack.contains(kind, &key.0, &scope.0)),
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Product(a), Self::Product(b)) => Arc::ptr_eq(a, b),
            (Self::Signed(a, x), Self::Signed(b, y)) => x == y && Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Store {
    pub(super) fn shipped_entry(&self, kind: u8, key: ContentHash) -> io::Result<Option<Entry>> {
        match &self.shipped {
            None => Ok(None),
            Some(Shipped::Product(store)) => {
                store.with(|packs| packs.get((kind, key.0), hpack::LOCAL))
            }
            Some(Shipped::Signed(pack, scope)) => Ok(pack
                .get(kind, &key.0, &scope.0)?
                .map(|bytes| Entry::Pending(bytes.into()))),
        }
    }

    /// A read-only view with no local records underneath its signed package.
    pub fn signed_package(pack: Arc<hpack::SignedFile>, scope: ContentHash) -> Self {
        Self {
            root: Default::default(),
            own: None,
            shipped: Some(Shipped::Signed(pack, scope)),
            records: None,
            image: false,
            origin: hpack::LOCAL,
            lock: None,
        }
    }

    /// Read the authenticated package before the build's writable cache.
    pub fn over_signed(mut self, pack: Arc<hpack::SignedFile>, scope: ContentHash) -> Self {
        self.shipped = Some(Shipped::Signed(pack, scope));
        self
    }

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
        self.shipped = Some(Shipped::Product(Shared::of(shipped, Trust::Product)));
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
            && match (&self.shipped, &other.shipped) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            }
    }
}

/// Library objects within an installed image.
pub const LIBRARY_OBJECTS: &str = "native";
