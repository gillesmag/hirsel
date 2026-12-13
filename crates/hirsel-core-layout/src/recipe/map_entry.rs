use super::{PhysicalLayout, RecipeRow, align_up, field_order, place_in_order};
use crate::shape::{FieldTy, Repr, Row};

/// Map storage holds `capacity` `(meta, key, value)` entries (`meta == 0` is vacant) followed by private lookup index storage excluded from cleanup and charges.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MapEntry {
    pub stride: u64,
    pub align: u64,
    pub meta: u64,
    pub key: u64,
    pub value: u64,
}

pub fn map_entry(shapes: &[Row], recipes: &[RecipeRow], k: &FieldTy, v: &FieldTy) -> MapEntry {
    PhysicalLayout::Native64.map_entry(shapes, recipes, k, v)
}

impl PhysicalLayout {
    pub fn map_entry(
        self,
        shapes: &[Row],
        recipes: &[RecipeRow],
        key: &FieldTy,
        value: &FieldTy,
    ) -> MapEntry {
        let measured = [
            (8, 8, 8),
            self.held_size(shapes, recipes, Repr::Own, key),
            self.held_size(shapes, recipes, Repr::Own, value),
        ];
        let align = measured.iter().map(|&(_, align, _)| align).max().unwrap();
        let (offsets, end) = place_in_order(&measured, &field_order(Repr::Own, &measured), 0)
            .expect("the front accepts the map-entry row");
        MapEntry {
            stride: align_up(end, align),
            align,
            meta: offsets[0],
            key: offsets[1],
            value: offsets[2],
        }
    }
}
