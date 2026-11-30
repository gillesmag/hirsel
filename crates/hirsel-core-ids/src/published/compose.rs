//! Reading a package image in another image's numbering and sealing the
//! composed tables (PKG §10).
use super::*;

/// A key is in its table's own numbering whatever image is being read or
/// written around the lookup.
pub(super) fn write_key(bytes: &mut Vec<u8>, key: &(impl Serialize + ?Sized)) -> io::Result<()> {
    if crate::relocate::is_active() {
        crate::relocate::with(None, || encoding::write_compact(bytes, key))
    } else {
        encoding::write_compact(bytes, key)
    }
}
impl Reader {
    /// A reader that passes every ordinal of its rows and records through
    /// `relocation`.
    pub fn relocating(
        namespace: ContentHash,
        source: Arc<dyn Source>,
        relocation: Option<Arc<dyn crate::relocate::Relocate>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            namespace,
            source,
            bindings: Mutex::default(),
            relocation,
        })
    }
    /// Decode a record that holds this image's tables but none of its
    /// ordinals: a body record, whose ids are its module's own.
    pub fn decode_unrelocated<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        self.bound(|| crate::relocate::with(None, f))
    }
    /// Decode one of this image's rows or records: its published descriptors
    /// resolve to this reader's tables and its ordinals pass through this
    /// reader's relocation.
    pub fn decode<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        let relocation = self.relocation.clone();
        if relocation.is_none() && !crate::relocate::is_active() {
            return self.bound(f);
        }
        self.bound(|| crate::relocate::with(relocation, f))
    }
}
/// A prefix with rows appended to it, read as one published prefix.
struct Sealed<T> {
    prefix: Option<Arc<Published<T>>>,
    overrides: BTreeMap<usize, T>,
    rows: Vec<T>,
    /// The appended rows by their lookup keys, for a keyed table.
    keys: Option<rustc_hash::FxHashMap<Vec<u8>, u32>>,
}
impl<T: Clone + Send + Sync> Provider<T> for Sealed<T> {
    fn row(&self, index: u32) -> io::Result<T> {
        let index = index as usize;
        let base = self
            .prefix
            .as_ref()
            .map_or(0, |p| p.descriptor.len as usize);
        if index >= base {
            return self
                .rows
                .get(index - base)
                .cloned()
                .ok_or_else(|| io::Error::other("published row outside its table"));
        }
        if let Some(row) = self.overrides.get(&index) {
            return Ok(row.clone());
        }
        let prefix = self.prefix.as_ref().unwrap();
        catch_io(|| Ok(prefix.row(index).clone()))
    }
    fn find(&self, key: &[u8]) -> io::Result<Option<u32>> {
        let Some(keys) = &self.keys else {
            return Err(io::Error::other("published table has no key index"));
        };
        if let Some(&row) = keys.get(key) {
            return Ok(Some(row));
        }
        match &self.prefix {
            Some(prefix) => prefix.provider.find(key),
            None => Ok(None),
        }
    }
}
impl<T: Clone + Serialize + Send + Sync + 'static> Table<T> {
    /// This table with its appended rows and overrides made part of its
    /// published prefix: a composed image's table, over which a request
    /// appends its own rows. `table` numbers it within `namespace`. A `keyed`
    /// table finds each row by its own bytes ([`Publisher::indexed_table`]).
    pub fn seal(&self, namespace: ContentHash, table: u32, keyed: bool) -> Self {
        let base = self.base_len() as u32;
        let keys = keyed.then(|| {
            self.own
                .iter()
                .enumerate()
                .map(|(i, row)| (with_lookup_key(row, <[u8]>::to_vec), base + i as u32))
                .collect()
        });
        Self::published(bind(
            Descriptor {
                namespace,
                table,
                len: self.len() as u32,
            },
            Arc::new(Sealed {
                prefix: self.prefix.clone(),
                overrides: self.overrides.clone(),
                rows: self.own.clone(),
                keys,
            }),
        ))
    }
}
impl<K, V> Map<K, V>
where
    K: Ord + std::hash::Hash + Clone + Serialize + Send + Sync + 'static,
    V: Clone + Serialize + Send + Sync + 'static,
{
    /// This map with its own entries made part of its published prefix, as
    /// [`Table::seal`]. An own entry for a prefix key replaces the prefix's.
    pub fn seal(&self, namespace: ContentHash, table: u32) -> Self {
        let base = self.prefix.as_ref().map_or(0, |p| p.descriptor.len);
        let mut rows: Vec<(K, V)> = self
            .own
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let keys = rows
            .iter()
            .enumerate()
            .map(|(i, (key, _))| (with_lookup_key(key, <[u8]>::to_vec), base + i as u32))
            .collect();
        Self::published(bind(
            Descriptor {
                namespace,
                table,
                len: base + rows.len() as u32,
            },
            Arc::new(Sealed {
                prefix: self.prefix.clone(),
                overrides: BTreeMap::new(),
                rows,
                keys: Some(keys),
            }),
        ))
    }
}
