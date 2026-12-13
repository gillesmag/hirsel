use super::*;

/// Keys use the table's own numbering regardless of any enclosing image relocation.
pub(super) fn write_key(bytes: &mut Vec<u8>, key: &(impl Serialize + ?Sized)) -> io::Result<()> {
    if crate::relocate::is_active() {
        crate::relocate::with(None, || encoding::write_compact(bytes, key))
    } else {
        encoding::write_compact(bytes, key)
    }
}
impl Reader {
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
    /// Decodes a record with table descriptors but local ordinals (e.g. body records).
    pub fn decode_unrelocated<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        self.bound(|| crate::relocate::with(None, f))
    }
    pub fn decode<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        let relocation = self.relocation.clone();
        if relocation.is_none() && !crate::relocate::is_active() {
            return self.bound(f);
        }
        self.bound(|| crate::relocate::with(relocation, f))
    }
}
struct Sealed<T> {
    prefix: Option<Arc<Published<T>>>,
    overrides: BTreeMap<usize, T>,
    rows: Vec<T>,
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
