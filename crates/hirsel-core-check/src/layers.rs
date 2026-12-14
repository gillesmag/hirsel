//! The declared-state record: one record per shape, the program's declared
//! tables free of their parse ([`hirsel_core_front::Declared`]). A store marks
//! the shape of each successful complete request; the second such request with
//! one shape writes the record and selects it. A refused, incomplete,
//! resource-stopped or reachable-only request, and a request served by
//! snapshot, write nothing. A native CLI build over a reachable library image
//! cannot prime this gate, even across edits with the same headers. A request
//! whose shape the store selects installs the record in place of declaration,
//! and counts it ([`crate::meter::Counters::declared_installs`]).
use crate::meter::{LayerClass, LayerFallback, Measurements};
use crate::store::Store;
use hirsel_core_ids::ContentHash;
use std::io;

/// The selection naming the published record.
pub const SELECTION: &str = "core-layers-v1";
pub(crate) const MARKER: &str = "core-layer-marker-v1";

pub(crate) struct Layer {
    pub(crate) key: ContentHash,
    mark: ContentHash,
    pub(crate) selected: bool,
    pub(crate) marked: bool,
}
impl Layer {
    pub(crate) fn read(store: &Store, shape: ContentHash) -> io::Result<Self> {
        let key = ContentHash::of_parts("hirsel.core-layer.v1", [shape.0.as_slice()]);
        let mark = ContentHash::of_parts("hirsel.core-layer-mark.v1", [shape.0.as_slice()]);
        Ok(Self {
            key,
            mark,
            selected: store.selection(SELECTION)? == Some(key),
            marked: store.selection(MARKER)? == Some(mark),
        })
    }
    pub(crate) fn measure(&self, result: &mut Measurements, reachable_only: bool) {
        let (class, fallback) = if self.selected {
            (LayerClass::Fast, None)
        } else {
            let fallback = if reachable_only {
                LayerFallback::ReachableOnly
            } else if self.marked {
                LayerFallback::ShapeMarked
            } else {
                LayerFallback::ShapeUnmarked
            };
            (LayerClass::Fallback, Some(fallback))
        };
        result.layer_class = Some(class);
        result.layer_fallback = fallback;
    }
    pub(crate) fn wanted(&self) -> bool {
        self.marked && !self.selected
    }
    pub(crate) fn finish(&self, store: &Store, record: Option<&[u8]>) -> io::Result<()> {
        match record {
            Some(bytes) => {
                store.put_keyed(self.key, bytes)?;
                store.select(SELECTION, self.key)
            }
            None if !self.selected && !self.marked => store.select(MARKER, self.mark),
            None => Ok(()),
        }
    }
}

/// The request-sequence law's view of one request: its shape when it
/// declared, and, when `law` is set, its declared tables.
#[cfg(any(test, feature = "native-test-fixtures"))]
#[derive(Debug, Default, PartialEq)]
pub struct Probe {
    /// The law reads this request's tables. Reading them decodes every library
    /// row, so other tests leave it off.
    pub law: bool,
    pub shape: Option<ContentHash>,
    pub installed: bool,
    pub tables: Vec<(&'static str, Vec<String>)>,
}
