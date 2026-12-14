//! Native layout recipes for the append-only type tables of a collection.
use hirsel_core_layout::{RecipeRow, Row};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Default)]
pub(super) struct Recipes {
    units: HashMap<usize, (usize, Rc<Vec<RecipeRow>>)>,
    shared: HashSet<RecipeRow>,
}

impl Recipes {
    pub(super) fn of(&mut self, unit: usize, types: &[Row]) -> Rc<Vec<RecipeRow>> {
        let (count, table) = self.units.entry(unit).or_default();
        if *count != types.len() {
            let rows = Rc::make_mut(table);
            let prefix = rows.len();
            if hirsel_core_layout::extend(types, rows).is_ok() {
                for recipe in &mut rows[prefix..] {
                    if let Some(shared) = self.shared.get(recipe) {
                        *recipe = shared.clone();
                    } else {
                        self.shared.insert(recipe.clone());
                    }
                }
            } else {
                // A refused table has no known field offsets or layout constants.
                rows.clear();
            }
            *count = types.len();
        }
        table.clone()
    }
}
