//! Blobs: content named by its SHA-256, kept as `BLOB` entries of the
//! store's packs and checked on every read by the xxh3-64 that the record
//! naming it carries.
use super::{Bare, Entry, Store, checksum, decode_bare, encode_bare, kind, wrote};
use hirsel_core_ids::ContentHash;
use sha2::{Digest, Sha256};
use std::io;

impl Bare {
    /// The name and read check of `bytes` as a blob: SHA-256 names them,
    /// xxh3-64 checks them on every read.
    pub(crate) fn of(bytes: &[u8]) -> Self {
        hirsel_core_front::cost_scope!("non-check", "archive write and digest");
        Self {
            address: ContentHash(Sha256::digest(bytes).into()),
            check: checksum(bytes),
        }
    }
}

impl Store {
    /// Put `bytes` as a blob named by their SHA-256. Its check travels in
    /// the record that names it, so an entry under the name whose bytes are
    /// not the record's fails the read check, a miss; a put always replaces
    /// the entry, since one already under the name may be such an entry.
    pub(crate) fn put_blob(&self, bytes: &[u8]) -> io::Result<Bare> {
        let bare = Bare::of(bytes);
        self.write_blob(bare, bytes)?;
        Ok(bare)
    }
    /// Put `bytes`, whose name and check are `bare` (`Bare::of`), as a blob.
    pub(crate) fn write_blob(&self, bare: Bare, bytes: &[u8]) -> io::Result<()> {
        self.put_entry(kind::BLOB, bare.address, bytes.into())?;
        wrote("bare");
        Ok(())
    }
    /// Put `bytes` as a blob and a record under `key` naming it.
    pub(crate) fn put_keyed_blob(&self, key: ContentHash, bytes: &[u8]) -> io::Result<Bare> {
        let bare = self.put_blob(bytes)?;
        self.put_keyed(key, &encode_bare(bare))?;
        Ok(bare)
    }
    /// The blob the record under `key` names, with its bytes, when both
    /// check.
    pub(crate) fn get_keyed_blob(&self, key: ContentHash) -> io::Result<Option<(Bare, Entry)>> {
        let Some(bare) = self.get(key)?.as_deref().and_then(decode_bare) else {
            return Ok(None);
        };
        Ok(self.get_blob(bare)?.map(|bytes| (bare, bytes)))
    }
    /// Whether the record under `key` checks and names a blob present in
    /// some layer. A blob's bytes are checked when they are read.
    pub(crate) fn has_keyed_blob(&self, key: ContentHash) -> io::Result<bool> {
        let Some(bare) = self.get(key)?.as_deref().and_then(decode_bare) else {
            return Ok(false);
        };
        self.has_blob(bare.address)
    }
    pub(crate) fn has_blob(&self, address: ContentHash) -> io::Result<bool> {
        Ok(self.entry(kind::BLOB, address)?.is_some())
    }
    /// A blob's bytes, read in place, when they pass their check: a blob
    /// damaged, or swapped for another's, is a miss.
    pub(crate) fn get_blob(&self, bare: Bare) -> io::Result<Option<Entry>> {
        crate::meter::law_report::store_read(|| {
            crate::meter::count(crate::meter::Count::ObjectsOpened, 1);
            Ok(self
                .entry(kind::BLOB, bare.address)?
                .filter(|bytes| checksum(bytes) == bare.check))
        })
    }
}
