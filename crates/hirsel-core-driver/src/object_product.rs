//! A linked object: the instance it was emitted for, the record key it is
//! stored under and its blob in the content store.
use crate::Store;
use crate::store::Bare;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::Identity;

#[path = "object_product/spool.rs"]
mod spool;
pub(super) use spool::{LinkRange, Spool};

pub(super) enum LinkBytes {
    Shared(std::sync::Arc<[u8]>),
    Entry(crate::store::Entry),
    Staged(Vec<u8>),
}

impl AsRef<[u8]> for LinkBytes {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Shared(bytes) => bytes,
            Self::Entry(bytes) => bytes.as_ref(),
            Self::Staged(bytes) => bytes,
        }
    }
}

impl LinkBytes {
    pub(super) fn into_shared(self) -> std::sync::Arc<[u8]> {
        match self {
            Self::Shared(bytes) => bytes,
            Self::Entry(bytes) => std::sync::Arc::from(bytes.as_ref()),
            Self::Staged(bytes) => bytes.into(),
        }
    }
}

pub struct ObjectProduct {
    pub(crate) definitions: super::glue::Definitions,
    pub private_variants: usize,
    pub instance: Identity,
    /// The key of the object's record; its coverage fragment is named from it.
    pub(crate) key: ContentHash,
    pub identity: ContentHash,
    /// The store that holds the object and, for a coverage object, its map
    /// fragment, which the link joins from here; none for an object held
    /// outside every store.
    pub(crate) store: Option<Store>,
    /// The object's read check (`Bare::check`).
    pub(crate) check: u64,
    /// The bytes this request checked or wrote, which the link hands the
    /// linker. None: a stored object named by a record, which the link reads
    /// and checks.
    pub(crate) bytes: Option<std::sync::Arc<[u8]>>,
    pub(super) range: Option<LinkRange>,
    pub(super) staged_debug: Option<LinkRange>,
    pub debug: Option<std::sync::Arc<hirsel_core_ir::source::NativeDebug>>,
    /// Stored debug rows: their store and blob. A link with debug lines
    /// reads them when `debug` is not in hand.
    pub(crate) debug_record: Option<(Store, Bare)>,
    pub compiled: bool,
}
impl ObjectProduct {
    /// Complete the linker inputs for independently emitted instances.
    pub fn link_inputs(mut instances: Vec<Self>) -> Vec<Self> {
        instances.extend(super::glue::collect(&instances).into_values());
        instances
    }

    /// A stored object named by a record this request did not write.
    pub(super) fn stored(
        instance: Identity,
        key: ContentHash,
        store: &Store,
        object: Bare,
        debug: Option<Bare>,
    ) -> Self {
        Self::stored_with(instance, key, store, object, debug, false)
    }
    /// A stored object this request compiled and wrote to `store`, releasing
    /// the in-memory object and debug buffers before the remaining misses emit.
    pub(super) fn stored_compiled(
        instance: Identity,
        key: ContentHash,
        store: &Store,
        object: Bare,
        debug: Option<Bare>,
    ) -> Self {
        Self::stored_with(instance, key, store, object, debug, true)
    }
    fn stored_with(
        instance: Identity,
        key: ContentHash,
        store: &Store,
        object: Bare,
        debug: Option<Bare>,
        compiled: bool,
    ) -> Self {
        Self {
            definitions: vec![],
            private_variants: 0,
            instance,
            key,
            identity: object.address,
            store: Some(store.clone()),
            check: object.check,
            bytes: None,
            range: None,
            staged_debug: None,
            debug: None,
            debug_record: debug.map(|d| (store.clone(), d)),
            compiled,
        }
    }
    /// An object this request read and checked, or emitted and wrote.
    pub(super) fn held(
        (instance, key): (Identity, ContentHash),
        store: &Store,
        object: Bare,
        native: hirsel_core_ir::source::NativeObject,
        debug: Option<Bare>,
        compiled: bool,
    ) -> Self {
        let mut product = Self::shared(
            (instance, key),
            store,
            (object, native.bytes.into()),
            native.debug.map(std::sync::Arc::new),
            compiled,
        );
        product.debug_record = debug.map(|d| (store.clone(), d));
        product
    }
    /// An object whose checked `bytes` this request holds, its debug rows
    /// `debug` in hand.
    pub(crate) fn shared(
        (instance, key): (Identity, ContentHash),
        store: &Store,
        (object, bytes): (Bare, std::sync::Arc<[u8]>),
        debug: Option<std::sync::Arc<hirsel_core_ir::source::NativeDebug>>,
        compiled: bool,
    ) -> Self {
        Self {
            definitions: vec![],
            private_variants: 0,
            instance,
            key,
            identity: object.address,
            store: Some(store.clone()),
            check: object.check,
            bytes: Some(bytes),
            range: None,
            staged_debug: None,
            debug,
            debug_record: None,
            compiled,
        }
    }
    pub(super) fn with_definitions(mut self, definitions: super::glue::Definitions) -> Self {
        self.definitions = definitions;
        self
    }
    pub(super) fn staged(
        (instance, key): (Identity, ContentHash),
        store: &Store,
        object: Bare,
        range: LinkRange,
        debug: Option<LinkRange>,
        compiled: bool,
    ) -> Self {
        let mut product = Self::stored_with(instance, key, store, object, None, compiled);
        product.range = Some(range);
        product.staged_debug = debug;
        product
    }

    pub(super) fn link_bytes(&self) -> std::io::Result<Option<LinkBytes>> {
        if let Some(range) = &self.range {
            return Ok(Some(LinkBytes::Staged(range.read()?)));
        }
        if let Some(bytes) = &self.bytes {
            return Ok(Some(LinkBytes::Shared(bytes.clone())));
        }
        let Some(store) = &self.store else {
            return Ok(None);
        };
        let bare = self.bare();
        if let Some(bytes) = crate::working_sets::get_link_blob(bare) {
            return Ok(Some(LinkBytes::Shared(bytes)));
        }
        let Some(entry) = store.get_blob(bare)? else {
            return Ok(None);
        };
        if let Some(shared) = crate::working_sets::insert_link_blob(bare, entry.as_ref()) {
            return Ok(Some(LinkBytes::Shared(shared)));
        }
        Ok(Some(LinkBytes::Entry(entry)))
    }

    pub(super) fn staged_debug(
        &self,
    ) -> std::io::Result<Option<hirsel_core_ir::source::NativeDebug>> {
        self.staged_debug.as_ref().map(LinkRange::debug).transpose()
    }

    /// The checked link bytes for tests and examples.
    #[doc(hidden)]
    pub fn read(&self) -> Vec<u8> {
        self.link_bytes()
            .expect("read link object")
            .expect("link object is stored")
            .as_ref()
            .to_vec()
    }
    pub(crate) fn bare(&self) -> Bare {
        Bare {
            address: self.identity,
            check: self.check,
        }
    }
    /// Put `bytes` in its store under this object's name, as a bad disk or
    /// another writer would, so its next read fails the record's check: for
    /// the integration tests, which cannot reach the store.
    #[doc(hidden)]
    pub fn put_stored(&self, bytes: &[u8]) -> std::io::Result<()> {
        let store = self.store.as_ref().ok_or(std::io::ErrorKind::NotFound)?;
        store.write_blob(self.bare(), bytes)
    }
}

#[cfg(feature = "native-test-fixtures")]
pub fn fixture_object(instance: Identity, bytes: Vec<u8>) -> ObjectProduct {
    let identity = ContentHash::of_bytes(&bytes);
    ObjectProduct {
        definitions: vec![],
        private_variants: 0,
        instance,
        key: identity,
        identity,
        check: hirsel_store::checksum(&bytes),
        bytes: Some(bytes.into()),
        store: None,
        range: None,
        staged_debug: None,
        debug: None,
        debug_record: None,
        compiled: true,
    }
}
