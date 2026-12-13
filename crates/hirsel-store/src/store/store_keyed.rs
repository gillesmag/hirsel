use super::*;

impl Store {
    pub fn put_keyed(&self, key: ContentHash, payload: &[u8]) -> io::Result<()> {
        self.put_entry(kind::RECORD, key, Arc::from(payload))
    }

    pub fn put_mutable(&self, key: ContentHash, payload: &[u8]) -> io::Result<()> {
        self.put_entry_mutable(kind::RECORD, key, Arc::from(payload))
    }

    pub fn put_keyed_value(
        &self,
        key: ContentHash,
        value: &impl serde::Serialize,
    ) -> io::Result<()> {
        let mut payload = Vec::new();
        {
            hirsel_core_ids::cost_scope!("non-check", "archive write and digest");
            encoding::write_fixed(&mut payload, value)?;
        }
        self.put_entry(kind::RECORD, key, Arc::from(payload))
    }
}

#[cfg(test)]
#[path = "store_keyed_tests.rs"]
mod tests;
