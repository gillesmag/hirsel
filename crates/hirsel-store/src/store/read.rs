use super::*;

impl Store {
    pub fn overlay(&self) -> Self {
        Self {
            records: Some(Arc::new(check_records::Records::new())),
            overlay: true,
            ..self.clone()
        }
    }

    pub fn overlay_damaged(&self) -> bool {
        self.overlay
            && self
                .records
                .as_ref()
                .is_some_and(|records| records.damaged())
    }

    pub fn entry(&self, kind: u8, key: ContentHash) -> io::Result<Option<Entry>> {
        if let Some(records) = &self.records {
            let entry = records.read((kind, key.0))?.map(Entry::Pending);
            if entry.is_some() || !self.overlay {
                return Ok(entry);
            }
        }
        // A shipped image writes its entries at the product's local origin.
        // Only the user's side is namespaced by the image identity.
        let mut entry = self.shipped_entry(kind, key)?;
        if entry.is_none()
            && let Some(own) = &self.own
        {
            entry = own.with(|packs| {
                if self.overlay {
                    packs.get_forwarding((kind, key.0), self.origin, false)
                } else {
                    packs.get((kind, key.0), self.origin)
                }
            })?;
        }
        if entry.is_some() {
            crate::meter::count(crate::meter::Count::FilesOpened, 1);
        }
        Ok(entry)
    }
    pub fn has_entry(&self, kind: u8, key: ContentHash) -> io::Result<bool> {
        if let Some(records) = &self.records {
            let present = records.contains((kind, key.0));
            if present || !self.overlay {
                return Ok(present);
            }
        }
        if let Some(shipped) = &self.shipped
            && shipped.contains(kind, key)?
        {
            return Ok(true);
        }
        if let Some(own) = &self.own {
            return own.with(|packs| packs.has_entry((kind, key.0), self.origin));
        }
        Ok(false)
    }
    pub fn get_current_bounded(
        &self,
        key: ContentHash,
        payload_limit: u64,
    ) -> io::Result<Option<Vec<u8>>> {
        let local = if self.overlay {
            self.overlay_record(key)?
        } else {
            None
        };
        let entry = match (local, &self.own) {
            (Some(entry), _) => Some(entry),
            (None, Some(own)) => own.with(|packs| {
                packs.get_current((kind::RECORD, key.0), self.origin, !self.overlay)
            })?,
            (None, None) => return self.get_bounded(key, payload_limit),
        };
        Ok(entry
            .filter(|bytes| bytes.as_ref().len() as u64 <= payload_limit)
            .map(|bytes| bytes.as_ref().to_vec()))
    }
    fn overlay_record(&self, key: ContentHash) -> io::Result<Option<Entry>> {
        if let Some(records) = &self.records
            && let Some(bytes) = records.read((kind::RECORD, key.0))?
        {
            return Ok(Some(Entry::Pending(bytes)));
        }
        self.shipped_entry(kind::RECORD, key)
    }
}
