use super::*;

impl Store {
    /// A body record's head and `ir_hash`, read under its address without
    /// its IR. `get_body` alone reads the IR. When copying a head forward
    /// across cache generations, its companion IR is carried with it.
    pub(crate) fn get_body_head(&self, key: ContentHash) -> io::Result<Option<Head>> {
        let image = crate::meter::ImageRead::start(self.image);
        let entry = if let Some(records) = &self.records {
            records.read((kind::HEAD, key.0))?.map(Entry::Pending)
        } else {
            let mut found = None;
            if let Some(shipped) = &self.shipped
                && let Some(entry) =
                    shipped.with(|packs| packs.get((kind::HEAD, key.0), hpack::LOCAL))?
            {
                crate::meter::count(crate::meter::Count::FilesOpened, 1);
                found = Some(entry);
            }
            if found.is_none()
                && let Some(own) = &self.own
                && let Some(entry) = own.with(|packs| {
                    packs.get_paired((kind::HEAD, key.0), (kind::IR, key.0), self.origin)
                })?
            {
                crate::meter::count(crate::meter::Count::FilesOpened, 1);
                found = Some(entry);
            }
            found
        };
        let Some(entry) = entry else {
            return Ok(None);
        };
        if let Some(image) = &image {
            image.opened();
            image.bytes(entry.as_ref().len());
        }
        Ok(Head::of(entry))
    }
}
