//! The rows of one dev publication. Equal declaration shapes preserve function
//! ordinals. Within that shape an equal file digest preserves every body in
//! the file, including its item-relative diagnostic sites.
use crate::{
    CheckProduct, ContentHash, DefPath, DefinitionProduct, Program, Resolution, check_index,
    reuse::Keys,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default)]
pub(crate) struct Bodies {
    store: PathBuf,
    context: Option<ContentHash>,
    damage_generation: u64,
    root: Option<ContentHash>,
    files: Vec<ContentHash>,
    by_file: Vec<BTreeMap<u32, usize>>,
    diagnosed: BTreeSet<usize>,
    definitions: BTreeMap<DefPath, Arc<DefinitionProduct>>,
    rows: BTreeMap<DefPath, check_index::Row>,
}

impl Bodies {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn select(
        &mut self,
        store: &Path,
        context: Option<ContentHash>,
        prior: &check_index::ProgramIndex,
        files: &[ContentHash],
        p: &Program,
        keys: &Keys,
        resolutions: &[Vec<Arc<Resolution>>],
        result: &mut CheckProduct,
        publication: &mut check_index::Publication,
    ) -> (usize, Vec<usize>) {
        let damage_generation = crate::store::body_damage_generation();
        let matching_root = self.root.is_some()
            && prior.root == self.root
            && self.store == store
            && self.damage_generation == damage_generation
            && prior.rows().len() == self.rows.len()
            && self.context == context
            && files.len() == self.files.len();
        let changed = if matching_root {
            keys.changed_bodies(
                &self.files,
                &self.by_file,
                prior.shape == Some(publication.shape),
                p,
                resolutions,
            )
        } else {
            None
        };
        let (hits, selected) = if let Some(mut selected) = changed {
            result.definitions = std::mem::take(&mut self.definitions);
            publication.rows = std::mem::take(&mut self.rows);
            selected.append(&mut self.diagnosed);
            (
                result.definitions.len() - selected.len(),
                selected.into_iter().collect(),
            )
        } else {
            self.by_file = vec![BTreeMap::new(); files.len()];
            self.diagnosed.clear();
            let selected = p
                .checked_bodies()
                .filter(|&f| p.fns[f].body.is_some())
                .collect::<Vec<_>>();
            for &f in &selected {
                let at = p.fns[f].at;
                self.by_file[at.module as usize].insert(at.item, f);
            }
            (0, selected)
        };
        self.context = context;
        self.damage_generation = damage_generation;
        self.store = store.to_owned();
        self.files = files.to_vec();
        self.root = None;
        (hits, selected)
    }

    pub(crate) fn checked(&mut self, f: usize, body: &DefinitionProduct) {
        if !body.check.refusals.is_empty()
            || body.check.resource_refusal.is_some()
            || !body.incomplete.is_empty()
        {
            self.diagnosed.insert(f);
        }
    }

    pub(crate) fn retain(
        &mut self,
        result: &CheckProduct,
        rows: &BTreeMap<DefPath, check_index::Row>,
    ) {
        self.definitions.clone_from(&result.definitions);
        self.rows.clone_from(rows);
    }

    pub(crate) fn published(&mut self, root: ContentHash) {
        self.root = Some(root);
    }
}
