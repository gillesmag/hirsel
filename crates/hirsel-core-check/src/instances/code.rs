//! Canonical instance bodies and retained source sites. A reach walk needs
//! every body's identity and dependencies, while codegen only decodes the
//! bodies it actually emits.
use hirsel_core_ids::DefPath;
use hirsel_core_ir::Module;
use hirsel_core_ir::normal::{Annex, RetainedSites};
use hirsel_core_ir::source::SourcePositions;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::sync::Arc;

#[derive(Clone)]
pub struct BodyCode(pub(super) Arc<Storage>);

pub(super) enum Storage {
    Plain(Arc<[u8]>),
    Frame { bytes: Box<[u8]>, len: usize },
}

impl BodyCode {
    pub(super) fn new(bytes: Vec<u8>) -> Self {
        // Keep tiny bodies directly readable. For larger bodies, canonical
        // shape tables and instruction rows compress heavily at zstd level 1
        // across all modes (dev, check, link-batch, and one-shot tests).
        if bytes.len() >= 1024
            && let Ok(frame) = hirsel_zstd::encode(&bytes, 1)
            && frame.len() < (bytes.len() * 3) / 4
        {
            return Self(Arc::new(Storage::Frame {
                bytes: frame.into_boxed_slice(),
                len: bytes.len(),
            }));
        }
        Self::from(Arc::<[u8]>::from(bytes))
    }

    pub fn len(&self) -> usize {
        match &*self.0 {
            Storage::Plain(bytes) => bytes.len(),
            Storage::Frame { len, .. } => *len,
        }
    }

    pub fn bytes(&self) -> Cow<'_, [u8]> {
        match &*self.0 {
            Storage::Plain(bytes) => Cow::Borrowed(bytes),
            Storage::Frame { bytes, len } => {
                Cow::Owned(hirsel_zstd::decode_bounded(bytes, *len).expect("local instance frame"))
            }
        }
    }

    pub fn shared(&self) -> Arc<[u8]> {
        match &*self.0 {
            Storage::Plain(bytes) => Arc::clone(bytes),
            Storage::Frame { .. } => Arc::from(self.bytes().into_owned()),
        }
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn shares_storage(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl From<Arc<[u8]>> for BodyCode {
    fn from(bytes: Arc<[u8]>) -> Self {
        Self(Arc::new(Storage::Plain(bytes)))
    }
}

/// Retained source anchors and debug bindings kept compact in memory while
/// remaining wire-compatible with [`RetainedSites`].
#[derive(Clone)]
pub struct CompactSites {
    items: Box<[DefPath]>,
    storage: SitesStorage,
}

#[derive(Clone)]
enum SitesStorage {
    Plain(RetainedSites),
    Frame { bytes: Box<[u8]>, len: usize },
}

impl CompactSites {
    pub(crate) fn from_sites(sites: RetainedSites) -> Self {
        let items: Box<[DefPath]> = sites.items().to_vec().into_boxed_slice();
        let mut raw = Vec::new();
        let storage = if hirsel_core_ids::encoding::write_fixed_vec(&mut raw, &sites).is_ok()
            && raw.len() >= 512
            && let Ok(frame) = hirsel_zstd::encode(&raw, 1)
            && frame.len() < (raw.len() * 3) / 4
        {
            SitesStorage::Frame {
                bytes: frame.into_boxed_slice(),
                len: raw.len(),
            }
        } else {
            SitesStorage::Plain(sites)
        };
        Self { items, storage }
    }

    pub(crate) fn items(&self) -> &[DefPath] {
        &self.items
    }

    fn decode(&self) -> Cow<'_, RetainedSites> {
        match &self.storage {
            SitesStorage::Plain(sites) => Cow::Borrowed(sites),
            SitesStorage::Frame { bytes, len } => {
                let raw =
                    hirsel_zstd::decode_bounded(bytes, *len).expect("local retained sites frame");
                let sites = hirsel_core_ids::encoding::read_fixed::<RetainedSites>(&raw)
                    .expect("local retained sites encoding");
                Cow::Owned(sites)
            }
        }
    }

    pub fn anchored_items(&self) -> Vec<DefPath> {
        self.decode().anchored_items()
    }

    pub fn annex(&self, sources: &SourcePositions<'_>) -> Annex {
        self.decode().annex(sources)
    }

    pub(crate) fn restore(&self, bytes: &[u8]) -> Module {
        self.decode().restore(bytes)
    }

    #[cfg(test)]
    pub(crate) fn is_compressed(&self) -> bool {
        matches!(self.storage, SitesStorage::Frame { .. })
    }
}

impl Serialize for CompactSites {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.decode().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CompactSites {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        RetainedSites::deserialize(deserializer).map(Self::from_sites)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_ir::{Anchor, Body, FuncId, Function, ItemId, Module, SigId};

    #[test]
    fn body_code_and_compact_sites_compress_outside_dev_mode_and_preserve_wire_format() {
        assert!(!crate::working_sets::building_dev());
        let raw = vec![0x42u8; 8192];
        let code = BodyCode::new(raw.clone());
        assert!(matches!(&*code.0, Storage::Frame { .. }));
        assert_eq!(code.len(), raw.len());
        assert_eq!(&*code.bytes(), raw.as_slice());

        let item = DefPath::from_full("app@1/main/work").unwrap();
        let mut body = Body::default();
        body.inst_anchors = (0..512)
            .map(|i| {
                Some(Anchor {
                    item: ItemId(0),
                    start: i * 4,
                    end: i * 4 + 3,
                })
            })
            .collect();
        let mut module = Module::default();
        module.items.push(item.clone());
        module.functions.push(Function {
            instance: hirsel_core_ir::InstanceId(0),
            signature: SigId(0),
            body: Some(body),
            versioned: false,
            cold: false,
            pack_export: false,
        });
        let raw_sites = RetainedSites::take(module);
        let compact = CompactSites::from_sites(raw_sites);
        assert!(compact.is_compressed());
        assert_eq!(compact.items(), std::slice::from_ref(&item));
        assert_eq!(compact.anchored_items(), vec![item.clone()]);

        let mut encoded = Vec::new();
        hirsel_core_ids::encoding::write_fixed_vec(&mut encoded, &compact).unwrap();
        let decoded_raw = hirsel_core_ids::encoding::read_fixed::<RetainedSites>(&encoded).unwrap();
        assert_eq!(decoded_raw.items(), compact.items());
        assert_eq!(decoded_raw.anchored_items(), vec![item]);
        let roundtrip = hirsel_core_ids::encoding::read_fixed::<CompactSites>(&encoded).unwrap();
        assert!(roundtrip.is_compressed());
        assert_eq!(roundtrip.items(), compact.items());
        let _ = FuncId(0);
    }
}
