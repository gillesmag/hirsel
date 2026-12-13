use super::{Bare, Entry, Store, checksum, decode_bare, encode_bare, kind, wrote};
use hirsel_core_ids::ContentHash;
use sha2::{Digest, Sha256};
use std::io;

impl Bare {
    pub fn of(bytes: &[u8]) -> Self {
        hirsel_core_ids::cost_scope!("non-check", "archive write and digest");
        Self {
            address: ContentHash(Sha256::digest(bytes).into()),
            check: checksum(bytes),
        }
    }
}

impl Store {
    /// Always replaces an existing entry since a damaged entry under the same hash is a miss.
    pub fn put_blob(&self, bytes: &[u8]) -> io::Result<Bare> {
        let bare = Bare::of(bytes);
        self.write_blob(bare, bytes)?;
        Ok(bare)
    }
    pub fn write_blob(&self, bare: Bare, bytes: &[u8]) -> io::Result<()> {
        self.put_entry(kind::BLOB, bare.address, bytes.into())?;
        wrote("bare");
        Ok(())
    }
    pub fn put_keyed_blob(&self, key: ContentHash, bytes: &[u8]) -> io::Result<Bare> {
        let bare = self.put_blob(bytes)?;
        self.put_keyed(key, &encode_bare(bare))?;
        Ok(bare)
    }
    pub fn put_keyed_blob_file(
        &self,
        key: ContentHash,
        path: &std::path::Path,
    ) -> io::Result<(Bare, Entry)> {
        let file = std::fs::File::open(path)?;
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a blob is at most usize"))?;
        let bytes = super::hpack::Bytes::map_file(&file, len)?;
        let bare = Bare::of(bytes.as_ref());
        self.put_file(kind::BLOB, bare.address, path)?;
        wrote("bare");
        self.put_keyed(key, &encode_bare(bare))?;
        Ok((bare, Entry::Packed(bytes)))
    }
    pub fn get_keyed_blob(&self, key: ContentHash) -> io::Result<Option<(Bare, Entry)>> {
        let Some(bare) = self.get(key)?.as_deref().and_then(decode_bare) else {
            return Ok(None);
        };
        Ok(self.get_blob(bare)?.map(|bytes| (bare, bytes)))
    }
    pub fn has_keyed_blob(&self, key: ContentHash) -> io::Result<bool> {
        let Some(bare) = self.get(key)?.as_deref().and_then(decode_bare) else {
            return Ok(false);
        };
        self.has_blob(bare.address)
    }
    pub fn has_blob(&self, address: ContentHash) -> io::Result<bool> {
        Ok(self.entry(kind::BLOB, address)?.is_some())
    }
    pub fn get_blob(&self, bare: Bare) -> io::Result<Option<Entry>> {
        crate::meter::law_report::store_read(|| {
            crate::meter::count(crate::meter::Count::ObjectsOpened, 1);
            Ok(self
                .entry(kind::BLOB, bare.address)?
                .filter(|bytes| checksum(bytes) == bare.check))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_keyed_blob_file_stores_and_maps_file_without_copy() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::cas(dir.path()).unwrap();
        let file = dir.path().join("unit.o");
        let payload = vec![0xA5u8; 64 * 1024];
        std::fs::write(&file, &payload).unwrap();

        let key = ContentHash::of_bytes(b"unit-key");
        let (bare, entry) = store.put_keyed_blob_file(key, &file).unwrap();
        assert!(matches!(entry, Entry::Packed(_)));
        assert_eq!(&*entry, payload.as_slice());

        let (loaded_bare, loaded_entry) = store.get_keyed_blob(key).unwrap().unwrap();
        assert_eq!(loaded_bare, bare);
        assert_eq!(&*loaded_entry, payload.as_slice());
    }
}
