use super::{Store, kind, packs};
use hirsel_core_ids::ContentHash;

#[cfg(any(test, feature = "test-internals"))]
impl Store {
    pub fn damage(&self, kind: u8, key: ContentHash, change: impl FnOnce(&mut Vec<u8>)) -> bool {
        self.rewrite(kind, key, true, change)
    }
    pub fn forge(&self, kind: u8, key: ContentHash, change: impl FnOnce(&mut Vec<u8>)) -> bool {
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
    pub fn selected(&self) -> Vec<ContentHash> {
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
    pub fn blob_names(&self) -> Vec<ContentHash> {
        let own = self.own.as_ref().expect("a store with packs");
        let names = own.with(|packs| packs.names(kind::BLOB, self.origin));
        names.unwrap().into_iter().map(ContentHash).collect()
    }
    pub fn get_entry(&self, kind: u8, key: ContentHash) -> Option<Vec<u8>> {
        Some(self.entry(kind, key).unwrap()?.as_ref().to_vec())
    }
}

#[cfg(any(test, feature = "native-test-fixtures"))]
impl Store {
    pub fn forget_record(&self, key: ContentHash) {
        self.forget(kind::RECORD, key);
    }
    pub fn forget(&self, kind: u8, key: ContentHash) {
        let own = self.own.as_ref().expect("a store with packs");
        while own
            .with(|packs| packs.rewrite((kind, key.0), self.origin, false, RESTALE, |_| None))
            .unwrap()
        {}
    }
}

#[cfg(any(test, feature = "test-internals"))]
const RESTALE: Option<packs::Restale> = Some(super::hpack::tests::stale);
#[cfg(all(
    not(any(test, feature = "test-internals")),
    feature = "native-test-fixtures"
))]
const RESTALE: Option<packs::Restale> = None;
