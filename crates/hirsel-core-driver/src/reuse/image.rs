//! Header rows as an image holds them, and as a composed image reads a
//! package image's (PKG §10).
use super::*;

// Per-identity cache: own rows sit in a flat Vec, while published prefix rows are
// allocated only as a request names it. Each semantic lookup is performed once.
pub(super) struct Demand<T> {
    base: usize,
    own: std::cell::RefCell<Vec<Option<T>>>,
    prefix: std::cell::RefCell<rustc_hash::FxHashMap<u32, T>>,
}
impl<T: Copy> Demand<T> {
    pub(super) fn new(base: usize, len: usize) -> Self {
        Self {
            base,
            own: std::cell::RefCell::new(vec![None; len - base]),
            prefix: Default::default(),
        }
    }
    #[inline]
    pub(super) fn get_or_try_init(
        &self,
        id: u64,
        f: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let id = id as usize;
        if id < self.base {
            if let Some(&value) = self.prefix.borrow().get(&(id as u32)) {
                return Ok(value);
            }
            let value = f()?;
            self.prefix.borrow_mut().insert(id as u32, value);
            return Ok(value);
        }
        if let Some(value) = self.own.borrow()[id - self.base] {
            return Ok(value);
        }
        let value = f()?;
        self.own.borrow_mut()[id - self.base] = Some(value);
        Ok(value)
    }
}

impl Headers {
    pub(crate) fn publish(
        &self,
        writer: &mut impl hirsel_core_ids::published::Publisher,
        outward: &[bool],
    ) -> io::Result<Self> {
        Ok(Self {
            rows: writer.cold_table(&self.rows)?,
            names: writer.cold_map(&self.names)?,
            closures: writer.outward_table(&self.closures, outward)?,
            prelude: self.prelude,
            prelude_reads: self.prelude_reads,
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
            prelude_reads: None,
        })
    }
    /// Append a package image's own rows, read in this table's numbering.
    pub(crate) fn import(&mut self, image: &Headers) {
        self.rows.extend(image.rows.iter().cloned());
        for (path, id) in image.names.iter() {
            self.names.insert(path.clone(), *id);
        }
        self.closures.extend(image.closures.iter().copied());
        self.prelude_reads = None;
    }
}
