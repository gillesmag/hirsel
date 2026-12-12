use super::Error;
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::native::recipe_build::read_packed_launch;
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::release_recipe::ObjectRef;
use hirsel_core_net::LaunchPlan;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const ADMITTED_CACHE_LIMIT: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AdmittedKey {
    code: PathBuf,
    root: ContentHash,
    root_len: u64,
    decoded_bytes: u64,
}

/// Keep checked launch and descriptor facts per admitted release without retaining the
/// verified Core closure or pinning native code while the Place is idle.
pub(super) struct AdmittedPacked {
    pub(super) plan: LaunchPlan,
    pub(super) recipe: hirsel_mod::ServingRecipe,
}

#[derive(Default)]
pub(super) struct AdmittedCache {
    entries: BTreeMap<AdmittedKey, AdmittedPacked>,
}

impl AdmittedCache {
    pub(super) fn get_or_load(
        &mut self,
        compiler: CompilerIdentity,
        code: &Path,
        root: ObjectRef,
        decoded_bytes: u64,
    ) -> Result<&AdmittedPacked, Error> {
        self.get_or_load_with(code, root, decoded_bytes, || {
            let (recipe, plan) =
                read_packed_launch(&CodeStore::new(code), root, decoded_bytes, compiler)?;
            Ok(AdmittedPacked { plan, recipe })
        })
    }

    fn get_or_load_with(
        &mut self,
        code: &Path,
        root: ObjectRef,
        decoded_bytes: u64,
        load: impl FnOnce() -> Result<AdmittedPacked, Error>,
    ) -> Result<&AdmittedPacked, Error> {
        let key = AdmittedKey {
            code: code.to_owned(),
            root: root.hash,
            root_len: root.len,
            decoded_bytes,
        };
        if !self.entries.contains_key(&key) {
            let loaded = load()?;
            if self.entries.len() >= ADMITTED_CACHE_LIMIT {
                self.entries.clear();
            }
            self.entries.insert(key.clone(), loaded);
        }
        Ok(self.entries.get(&key).expect("admitted above"))
    }
}

/// Whether two launch plans give an Execution the same grant table and `places`
/// stream. The root limit, Place allowance and target are not grants: a
/// replacement registers under its own.
pub(super) fn same_grants(head: &LaunchPlan, next: &LaunchPlan) -> bool {
    let LaunchPlan {
        parameters,
        net_rules,
        unix_roots,
        env_patterns,
        root_limit: _,
        place_allowance: _,
        accepts_place_links,
        target: _,
    } = head;
    *parameters == next.parameters
        && *accepts_place_links == next.accepts_place_links
        && *net_rules == next.net_rules
        && *unix_roots == next.unix_roots
        && *env_patterns == next.env_patterns
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_admitted(root: ContentHash) -> AdmittedPacked {
        let pinned = || hirsel_mod::PinnedDescriptor {
            identity: vec![1; 32],
            revision: ContentHash([2; 32]),
        };
        let install = || hirsel_mod::InstallEntry {
            member: ContentHash([3; 32]),
            signature: ContentHash([4; 32]),
            descriptor: pinned(),
            waits: false,
        };
        AdmittedPacked {
            plan: LaunchPlan {
                parameters: Vec::new(),
                net_rules: Vec::new(),
                unix_roots: BTreeMap::new(),
                env_patterns: None,
                root_limit: 1 << 20,
                place_allowance: Some(1 << 16),
                accepts_place_links: false,
                target: "x86_64-unknown-linux-gnu".into(),
            },
            recipe: hirsel_mod::ServingRecipe {
                root,
                registration: pinned(),
                factory: pinned(),
                install: install(),
                prepare: install(),
                schema: ContentHash([5; 32]),
            },
        }
    }

    #[test]
    fn admitted_cache_retains_multiple_assemblies_and_separates_bounds() {
        let mut cache = AdmittedCache::default();
        let code = Path::new("/tmp/code");
        let root_a = ObjectRef {
            hash: ContentHash([0xaa; 32]),
            len: 100,
        };
        let root_b = ObjectRef {
            hash: ContentHash([0xbb; 32]),
            len: 200,
        };
        let mut loads = 0usize;

        let fetch =
            |cache: &mut AdmittedCache, loads: &mut usize, root: ObjectRef, decoded: u64| {
                cache
                    .get_or_load_with(code, root, decoded, || {
                        *loads += 1;
                        Ok(fake_admitted(root.hash))
                    })
                    .unwrap()
                    .recipe
                    .root
            };

        // First loads for A and B populate the cache.
        assert_eq!(fetch(&mut cache, &mut loads, root_a, 1024), root_a.hash);
        assert_eq!(fetch(&mut cache, &mut loads, root_b, 1024), root_b.hash);
        assert_eq!(loads, 2);

        // Alternating between A and B must hit the cache with zero thrashing.
        for _ in 0..5 {
            assert_eq!(fetch(&mut cache, &mut loads, root_a, 1024), root_a.hash);
            assert_eq!(fetch(&mut cache, &mut loads, root_b, 1024), root_b.hash);
        }
        assert_eq!(loads, 2);

        // Distinct decoded_bytes or root.len must NOT falsely hit a cached entry.
        assert_eq!(fetch(&mut cache, &mut loads, root_a, 512), root_a.hash);
        assert_eq!(loads, 3);
        let root_a_other_len = ObjectRef {
            hash: root_a.hash,
            len: 101,
        };
        assert_eq!(
            fetch(&mut cache, &mut loads, root_a_other_len, 1024),
            root_a.hash
        );
        assert_eq!(loads, 4);

        // Failed loads must not evict or poison existing entries.
        let err = cache.get_or_load_with(code, root_a, 1, || Err("over decode bound".into()));
        assert!(err.is_err());
        assert_eq!(fetch(&mut cache, &mut loads, root_a, 1024), root_a.hash);
        assert_eq!(loads, 4);
    }
}

pub fn dev_pack_service_refusal(services: &hirsel_launch::Services) -> Option<&'static str> {
    use hirsel_core_ids::launch::GrantKind;
    if let Some(kind) = services.process_service() {
        return Some(match kind {
            GrantKind::Handover => "Handover requires a dedicated process",
            GrantKind::Cores => "positive Cores requires a dedicated process",
            _ => "the launch service requires a dedicated process",
        });
    }
    services
        .has_places_grants()
        .then_some("the Place has places grants")
}
