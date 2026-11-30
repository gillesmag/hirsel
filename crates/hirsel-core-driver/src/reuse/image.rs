//! Header rows as an image holds them, and as a composed image reads a
//! package image's (PKG §10).
use super::*;

impl Headers {
    pub(crate) fn publish(
        &self,
        writer: &mut impl hirsel_core_ids::published::Publisher,
        outward: &[bool],
    ) -> io::Result<Self> {
        Ok(Self {
            rows: writer.table(&self.rows)?,
            names: writer.map(&self.names)?,
            closures: writer.outward_table(&self.closures, outward)?,
            prelude: self.prelude,
        })
    }
    /// A package image's header rows (PKG §10): those of the definitions past
    /// `index`'s image prefix, each with its closure hash.
    pub(crate) fn publish_own(
        &self,
        index: &NameIndex,
        writer: &mut impl hirsel_core_ids::published::Publisher,
    ) -> io::Result<Self> {
        let base = index.definitions.base_len();
        let mut keys = Keys::bare(index, self.clone());
        keys.prelude = prelude(index);
        let mut rows = Vec::with_capacity(self.rows.len().saturating_sub(base));
        let mut closures = Vec::with_capacity(rows.capacity());
        for id in base..self.rows.len() {
            let row = self.rows[id].clone();
            closures.push(match row {
                Some(_) => Some(keys.closure(index, id)?),
                None => None,
            });
            rows.push(row);
        }
        let names: hirsel_core_ids::published::Map<DefPath, DefinitionId> = self
            .names
            .own_iter()
            .filter(|(_, id)| id.0 as usize >= base)
            .map(|(path, id)| (path.clone(), *id))
            .collect();
        Ok(Self {
            rows: writer.table(&rows.into())?,
            names: writer.map(&names)?,
            closures: writer.table(&closures.into())?,
            prelude: None,
        })
    }
    /// Append a package image's own rows, read in this table's numbering.
    pub(crate) fn import(&mut self, image: &Headers) {
        self.rows.extend(image.rows.iter().cloned());
        for (path, id) in image.names.iter() {
            self.names.insert(path.clone(), *id);
        }
        self.closures.extend(image.closures.iter().copied());
    }
}
