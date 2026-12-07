use hirsel_core_driver::{CheckProduct, NativeStop, Reachable};
use hirsel_core_ids::DefPath;
use hirsel_core_layout::law;
use std::collections::{BTreeMap, BTreeSet};

type Locations = BTreeMap<String, (DefPath, u32)>;

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
pub(in crate::test_run) struct Sites(BTreeMap<String, Locations>);

impl Sites {
    pub(super) fn get(&self, callee: &str) -> Option<&Locations> {
        self.0.get(callee)
    }

    pub(in crate::test_run) fn for_reached(
        product: &CheckProduct,
        reached: &Reachable<'_>,
    ) -> Result<Self, NativeStop> {
        let mut by_definition = BTreeMap::<(u64, DefPath), BTreeSet<u32>>::new();
        for (callee, definition, offset) in reached.law_sites()? {
            by_definition
                .entry((callee, definition))
                .or_default()
                .insert(offset);
        }
        let items = by_definition
            .keys()
            .map(|(_, path)| path.clone())
            .collect::<Vec<_>>();
        let sources = product.native_sources(&items)?;
        let positions = sources.positions();
        let mut result = Self::default();
        for ((callee, definition), offsets) in by_definition {
            let locations = result
                .0
                .entry(law::CALLEES[callee as usize].to_owned())
                .or_default();
            for (ordinal, offset) in (1u32..).zip(offsets) {
                if let Some((file, line, column)) = positions.position(&definition, offset) {
                    locations.insert(
                        format!("{}:{line}:{column}", file.path),
                        (definition.clone(), ordinal),
                    );
                }
            }
        }
        Ok(result)
    }
}
