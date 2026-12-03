//! Records whose name is derived from their inputs.
use super::*;

impl Store {
    /// Put `payload` under `key`, an address its caller derives from the
    /// payload's inputs, never from its bytes: the entry's check guards the
    /// bytes on every read and no digest of them is computed. A key's
    /// payload is a function of its inputs, so a later put replaces it.
    pub fn put_keyed(&self, key: ContentHash, payload: &[u8]) -> io::Result<()> {
        self.put_entry(kind::RECORD, key, Arc::from(payload))
    }

    /// Put a mutable record under `key`, assigning a store-local logical write
    /// revision in bounded caches so copy-forward and merge keep the newest
    /// logical write.
    pub fn put_mutable(&self, key: ContentHash, payload: &[u8]) -> io::Result<()> {
        self.put_entry_mutable(kind::RECORD, key, Arc::from(payload))
    }

    /// Encode `value` and put it under `key` (`put_keyed`). A value that
    /// fails to encode puts nothing.
    pub(crate) fn put_keyed_value(
        &self,
        key: ContentHash,
        value: &impl serde::Serialize,
    ) -> io::Result<()> {
        let mut payload = Vec::new();
        {
            hirsel_core_front::cost_scope!("non-check", "archive write and digest");
            encoding::write_fixed(&mut payload, value)?;
        }
        self.put_entry(kind::RECORD, key, Arc::from(payload))
    }
}

#[cfg(test)]
#[path = "store_keyed_tests.rs"]
mod tests;
