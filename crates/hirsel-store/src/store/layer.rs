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
                store.with(|packs| packs.get_forwarding((kind, key.0), hpack::LOCAL, !self.overlay))
            }
            Some(Shipped::Signed(pack, scope)) => Ok(pack
                .get(kind, &key.0, &scope.0)?
                .map(|bytes| Entry::Pending(bytes.into()))),
        }
    }

    pub fn over_signed(mut self, pack: Arc<hpack::SignedFile>, scope: ContentHash) -> Self {
        self.shipped = Some(Shipped::Signed(pack, scope));
        self
    }

    pub fn library(cas: &Path, image: &Path, identity: ContentHash) -> io::Result<Self> {
        let side = ContentHash::of_parts("hirsel.library-side.v1", [&identity.0[..]]);
        Ok(Self::cas(cas)?.side(side).over(image))
    }
    pub fn over(mut self, image: &Path) -> Self {
        let shipped = image.join(LIBRARY_OBJECTS).join(PACKS);
        self.shipped = Some(Shipped::Product(Shared::of(shipped, Trust::Product)));
        self
    }
    pub fn same_entries(&self, other: &Store) -> bool {
        let same = |a: &Option<Arc<Shared>>, b: &Option<Arc<Shared>>| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let records = match (&self.records, &other.records) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        records
            && self.origin == other.origin
            && same(&self.own, &other.own)
            && match (&self.shipped, &other.shipped) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            }
    }
}

pub const LIBRARY_OBJECTS: &str = "native";
