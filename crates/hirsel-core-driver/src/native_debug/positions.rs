use crate::source_delta::Uses;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::source::{CodegenRemark, NativeDebug, NativeLocation, ReleaseSite};
use hirsel_native_link::native_debug::{Located, ProductLocations, SourceBindings};
use rustc_hash::FxHashMap;
use std::sync::Arc;

pub(crate) fn bind_detached<'a>(
    products: impl IntoIterator<Item = &'a Arc<NativeDebug>>,
    sources: &dyn SourceBindings,
    map: Option<ContentHash>,
    release: &[ReleaseSite],
    remarks: &[CodegenRemark],
    image: &[u8],
) -> Result<Vec<u8>, String> {
    // Release locations depend on entry-plan sites outside the map's key.
    let map = map.filter(|_| release.is_empty());
    let products = products
        .into_iter()
        .map(|rows| (rows.as_ref(), Positions::new(rows, map)));
    hirsel_native_link::native_debug::bind_linked(products, sources, release, remarks, image)
}

type Rows = FxHashMap<Option<NativeLocation>, Located>;
pub(crate) type Locations = Arc<(Rows, Uses)>;

struct Positions<'a> {
    product: &'a Arc<NativeDebug>,
    key: Option<(ContentHash, usize)>,
    prior: Option<Locations>,
    located: Rows,
    uses: Uses,
}

impl<'a> Positions<'a> {
    fn new(product: &'a Arc<NativeDebug>, map: Option<ContentHash>) -> Self {
        let key = map.map(|map| (map, Arc::as_ptr(product) as usize));
        let prior = key.and_then(|key| {
            DEBUG_POSITIONS
                .get(&key)
                .or_else(|| {
                    let transition = crate::source_delta::transition(key.0)?;
                    let prior = DEBUG_POSITIONS.get(&(transition.from, key.1))?;
                    transition.keeps(&prior.1.1).then_some(prior)
                })
                .map(|(_, positions)| positions)
        });
        Self {
            product,
            key,
            prior,
            located: Rows::default(),
            uses: Uses::default(),
        }
    }
}

impl ProductLocations for Positions<'_> {
    fn resolve(
        &mut self,
        loc: Option<NativeLocation>,
        locate: impl FnOnce() -> Located,
    ) -> Located {
        if let Some(at) = self.prior.as_ref().and_then(|prior| prior.0.get(&loc)) {
            return *at;
        }
        let at = locate();
        if self.key.is_some() {
            if let Some(location) = loc {
                self.uses
                    .looked_up(&self.product.items[location.item as usize]);
            }
            if let Some(file) = at.file {
                self.uses.landed(file);
            }
            self.located.insert(loc, at);
        }
        at
    }

    fn finish(mut self) {
        let Some(key) = self.key else { return };
        let locations = if self.located.is_empty() {
            let Some(prior) = self.prior else { return };
            prior
        } else {
            if let Some(prior) = self.prior {
                self.located
                    .extend(prior.0.iter().map(|(&loc, &at)| (loc, at)));
                self.uses.extend(&prior.1);
            }
            Arc::new((self.located, self.uses))
        };
        // Holding the rows prevents another product from acquiring their address.
        DEBUG_POSITIONS.insert(key, (Arc::clone(self.product), locations));
    }
}

/// Where each location of a shared product's debug rows lands in a source
/// map (`native_debug::side`), by the map's key and the rows' address; the
/// entry holds the rows, so that address names them while it is remembered.
pub(crate) static DEBUG_POSITIONS: crate::working_sets::Memo<
    (ContentHash, usize),
    (
        Arc<hirsel_core_ir::source::NativeDebug>,
        crate::native_debug::positions::Locations,
    ),
> = crate::working_sets::Memo::new().shed(crate::working_sets::Shed::HEAVY_BUILD);
