use super::{Store, kind, packs};
use hirsel_core_ids::ContentHash;

#[cfg(test)]
impl Store {
    /// Rewrite the `kind` entry under `key` in the newest pack holding it as
    /// `change` makes it, under its old check, as damage on disk would leave
    /// it. Whether the entry was found.
    pub(crate) fn damage(
        &self,
        kind: u8,
        key: ContentHash,
        change: impl FnOnce(&mut Vec<u8>),
    ) -> bool {
        self.rewrite(kind, key, true, change)
    }
    /// Rewrite the `kind` entry under `key` as `change` makes it, under a
    /// check of its new bytes: an entry that passes every check and still
    /// holds what its key does not name.
    pub(crate) fn forge(
        &self,
        kind: u8,
        key: ContentHash,
        change: impl FnOnce(&mut Vec<u8>),
    ) -> bool {
        self.rewrite(kind, key, false, change)
    }
    fn rewrite(
        &self,
        kind: u8,
        key: ContentHash,
        stale: bool,
        change: impl FnOnce(&mut Vec<u8>),
    ) -> bool {
        let own = self.own.as_ref().expect("a store with packs");
        own.with(|packs| {
            packs.rewrite((kind, key.0), self.origin, stale, RESTALE, |bytes| {
                let mut bytes = bytes.to_vec();
                change(&mut bytes);
                Some(bytes)
            })
        })
        .unwrap()
    }
    /// The address every selection of this store selects.
    pub(crate) fn selected(&self) -> Vec<ContentHash> {
        let own = self.own.as_ref().expect("a store with packs");
        let names = own
            .with(|packs| packs.names(kind::SELECTION, self.origin))
            .unwrap();
        names
            .into_iter()
            .filter_map(|name| self.get_entry(kind::SELECTION, ContentHash(name)))
            .filter_map(|bytes| <[u8; 32]>::try_from(&bytes[..]).ok().map(ContentHash))
            .collect()
    }
    /// The names of this store's blobs.
    pub(crate) fn blob_names(&self) -> Vec<ContentHash> {
        let own = self.own.as_ref().expect("a store with packs");
        let names = own.with(|packs| packs.names(kind::BLOB, self.origin));
        names.unwrap().into_iter().map(ContentHash).collect()
    }
    /// The bytes of the `kind` entry under `key`.
    pub(crate) fn get_entry(&self, kind: u8, key: ContentHash) -> Option<Vec<u8>> {
        Some(self.entry(kind, key).unwrap()?.as_ref().to_vec())
    }
}

#[cfg(any(test, feature = "native-test-fixtures"))]
impl Store {
    /// Remove the record under `key` from every pack, as an evicted record
    /// is gone.
    pub fn forget_record(&self, key: ContentHash) {
        self.forget(kind::RECORD, key);
    }
    /// Remove the `kind` entry under `key` from every pack.
    pub(crate) fn forget(&self, kind: u8, key: ContentHash) {
        let own = self.own.as_ref().expect("a store with packs");
        while own
            .with(|packs| packs.rewrite((kind, key.0), self.origin, false, RESTALE, |_| None))
            .unwrap()
        {}
    }
}

/// How a rewritten pack gives a damaged entry its old check back; only this
/// crate's tests can damage an entry.
#[cfg(test)]
const RESTALE: Option<packs::Restale> = Some(super::hpack::tests::stale);
#[cfg(all(not(test), feature = "native-test-fixtures"))]
const RESTALE: Option<packs::Restale> = None;
