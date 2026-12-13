use super::*;

impl Store {
    pub fn get_body_head(&self, key: ContentHash) -> io::Result<Option<Head>> {
        let image = crate::meter::ImageRead::start(self.image);
        let mut entry = None;
        if let Some(records) = &self.records {
            entry = records.read((kind::HEAD, key.0))?.map(Entry::Pending);
        }
        if entry.is_none() && (self.records.is_none() || self.overlay) {
            let mut found = self.shipped_entry(kind::HEAD, key)?;
            if found.is_some() {
                crate::meter::count(crate::meter::Count::FilesOpened, 1);
            }
            if found.is_none()
                && let Some(own) = &self.own
                && let Some(entry) = own.with(|packs| {
                    if self.overlay {
                        packs.get_forwarding((kind::HEAD, key.0), self.origin, false)
                    } else {
                        packs.get_paired((kind::HEAD, key.0), (kind::IR, key.0), self.origin)
                    }
                })?
            {
                crate::meter::count(crate::meter::Count::FilesOpened, 1);
                found = Some(entry);
            }
            entry = found;
        }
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
