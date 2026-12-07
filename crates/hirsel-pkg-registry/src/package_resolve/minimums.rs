use super::Resolution;
use crate::package_content::{Id, Library, PackageArchive, Root};
use hirsel_core_ids::hirsel_version::Core;
use std::collections::{BTreeMap, VecDeque};

impl Resolution {
    /// MIN-6: each member the archive carries declares a minimum that covers every
    /// package of its tested closure and the first Hirsel that reads the encoding this
    /// toolchain writes (`first_reader`). A refusal leaves nothing written.
    pub(super) fn pack_minimums(
        &self,
        archive: &PackageArchive,
        first_reader: Core,
    ) -> Result<(), String> {
        for (root, library) in &archive.entries {
            let content = &library.content;
            // A toolchain package ships with its toolchain and declares no minimum.
            let Some(member) = self
                .workspace
                .members
                .get(&content.id)
                .filter(|_| content.min_hirsel != Core::LOCAL)
            else {
                continue;
            };
            let manifest = member.manifest_path.display();
            let declared = content.min_hirsel;
            // Breadth first, so the first path to each root is a least one.
            let mut paths: BTreeMap<Root, Vec<&Id>> = BTreeMap::from([(*root, vec![&content.id])]);
            let mut queue = VecDeque::from([*root]);
            let mut worst: Option<(&Library, Root)> = None;
            while let Some(at) = queue.pop_front() {
                let reached = &archive.entries[&at];
                if reached.content.min_hirsel > declared
                    && worst.is_none_or(|(library, _)| {
                        reached.content.min_hirsel > library.content.min_hirsel
                    })
                {
                    worst = Some((reached, at));
                }
                for next in reached.content.edges().into_values().flatten() {
                    if archive.entries.contains_key(&next) && !paths.contains_key(&next) {
                        let mut path = paths[&at].clone();
                        path.push(&archive.entries[&next].content.id);
                        paths.insert(next, path);
                        queue.push_back(next);
                    }
                }
            }
            if let Some((dependency, at)) = worst {
                let required = dependency.content.min_hirsel;
                let path = paths[&at]
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" -> ");
                return Err(format!(
                    "{manifest}: min_hirsel: {} declares {declared}, but {} {} requires Hirsel {required}\n  {path}\n  set min_hirsel: \"{required}\" in {manifest}, or select a release of {} that fits",
                    content.id,
                    dependency.content.id,
                    dependency.content.version,
                    dependency.content.id
                ));
            }
            if declared < first_reader {
                return Err(format!(
                    "{manifest}: min_hirsel: this Hirsel writes package encoding {}, which Hirsel {first_reader} first reads; declare at least \"{first_reader}\"",
                    crate::package_content::CONTENT_VERSION
                ));
            }
        }
        Ok(())
    }
}
