use super::*;

impl Store {
    /// A body record's head and `ir_hash`, read under its address without
    /// its IR. `get_body` alone reads the IR.
    pub(crate) fn get_body_head(&self, key: ContentHash) -> io::Result<Option<Head>> {
        let image = crate::meter::ImageRead::start(self.image);
        let Some(entry) = self.entry(kind::HEAD, key)? else {
            return Ok(None);
        };
        if let Some(image) = &image {
            image.opened();
            image.bytes(entry.as_ref().len());
        }
        Ok(Head::of(entry))
    }
}
