use super::objects::Records;
use super::{Artifact, Image, ImageFile, Images};
use hirsel_core_driver::code_admission::ObjectKey;
use hirsel_core_driver::code_store::{CodeStore, ObjectKind};
use hirsel_core_ids::ContentHash;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

const RESOLVED_CACHE_LIMIT: usize = 512;

pub(crate) struct Stores {
    compiler: hirsel_core_ids::CompilerIdentity,
    publication_grace: std::time::Duration,
    records: Arc<Records>,
    code_root: std::path::PathBuf,
    code: CodeStore,
    edge: Option<Arc<super::EdgeHost>>,
    resolved: Mutex<BTreeMap<[u8; 32], Image>>,
    remembered_descriptions: Mutex<BTreeMap<[u8; 32], ContentHash>>,
    #[cfg(test)]
    resolve_loads: std::sync::atomic::AtomicUsize,
}

impl Stores {
    pub fn open(
        compiler: hirsel_core_ids::CompilerIdentity,
        state: &Path,
        publication_grace: std::time::Duration,
    ) -> io::Result<Self> {
        let objects = state.join("objects");
        std::fs::create_dir_all(&objects)?;
        Ok(Self {
            compiler,
            publication_grace,
            records: Arc::new(Records::open(&objects)?),
            code_root: state.join("code"),
            code: CodeStore::new(state.join("code")),
            edge: None,
            resolved: Mutex::new(BTreeMap::new()),
            remembered_descriptions: Mutex::new(BTreeMap::new()),
            #[cfg(test)]
            resolve_loads: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub(crate) fn host_edge(&mut self, edge: super::EdgeHost) {
        self.edge = Some(Arc::new(edge));
    }

    fn certs_host(&self, edge: &Arc<super::EdgeHost>) -> Result<Image, String> {
        let failed = |e: io::Error| format!("certs_host {}: {e}", edge.program.display());
        let mut file = std::fs::File::open(&edge.program).map_err(failed)?;
        let mut hash = hirsel_core_ids::sha256::Sha256Writer::default();
        io::copy(&mut file, &mut hash).map_err(failed)?;
        let n_place = hirsel_launch::allowance(&edge.program)
            .ok_or_else(|| failed(io::Error::other("the helper states no Place allowance")))?;
        Ok(Image {
            sealed: Vec::new(),
            services: hirsel_launch::read_services(&file).map_err(failed)?,
            artifact: Artifact::Executable {
                path: edge.program.clone(),
                file: ImageFile::Verified(file),
            },
            digest: hash.finish(),
            assembly: super::CERTS_ASSEMBLY,
            recipe: None,
            n_place,
            place: true,
            recording: false,
            prefix: Vec::new(),
            edge: Some(edge.clone()),
            env: None,
        })
    }
}

impl Stores {
    pub fn records(&self) -> Arc<Records> {
        self.records.clone()
    }
}

impl Stores {
    fn image(&self, record: hirsel_core_driver::AssemblyRecord) -> Result<Image, String> {
        #[cfg(test)]
        self.resolve_loads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let recipe = record
            .read_recipe(&self.code)
            .map_err(|e| format!("recipe: {e}"))?;
        hirsel_core_driver::foreign_archive::late_load::require_stored_p3(
            self.compiler,
            &recipe,
            record.link_closure,
        )
        .map_err(|error| error.to_string())?;
        if record.packed {
            let module = self
                .records
                .open_module_named(record.identity, record.digest)
                .map_err(|e| format!("module: {e}"))?;
            let services = hirsel_core_driver::native::recipe_build::read_serve_services(
                &self.code,
                &recipe,
                record.decoded_bytes,
                self.compiler,
            )
            .map_err(|error| format!("packed launch config: {error}"))?;
            return Ok(Image {
                sealed: super::sealed::Entry::packed_recipe(&recipe.launch.grants)
                    .map_err(|e| e.to_string())?,
                services,
                artifact: Artifact::Packed(super::PackedRelease {
                    code: self.code_root.clone(),
                    root: hirsel_core_ir::release_recipe::ObjectRef {
                        hash: record.recipe,
                        len: record.recipe_len,
                    },
                    decoded_bytes: record.decoded_bytes,
                    module,
                }),
                digest: record.digest.0,
                assembly: record.identity.0,
                recipe: (record.recipe.0 != [0; 32]).then_some(record.recipe.0),
                n_place: recipe.launch.n_place,
                place: true,
                recording: false,
                prefix: Vec::new(),
                edge: None,
                env: None,
            });
        }
        let verified = self
            .records
            .open_image(record.digest)
            .map_err(|e| format!("image: {e}"))?;
        let place = hirsel_launch::is_place(&verified);
        let declared = hirsel_launch::read_services(&verified)
            .map_err(|error| format!("image launch config: {error}"))?;
        Ok(Image {
            sealed: super::sealed::Entry::check_recipe(&recipe.launch.grants)
                .map_err(|e| e.to_string())?,
            services: hirsel_launch::Services {
                resolver: hirsel_core_driver::native_entry::resolver::from_recipe(&recipe),
                ..declared
            },
            artifact: Artifact::Executable {
                path: self.records.image_path(record.digest),
                file: ImageFile::Verified(verified),
            },
            digest: record.digest.0,
            assembly: record.identity.0,
            recipe: (record.recipe.0 != [0; 32]).then_some(record.recipe.0),
            n_place: recipe.launch.n_place,
            place,
            recording: record.recording,
            prefix: hirsel_core_driver::exec_launch::arguments(&recipe).collect(),
            edge: None,
            env: env_grant(&recipe),
        })
    }
    fn cached_image(&self, assembly: [u8; 32]) -> Option<Image> {
        self.resolved
            .lock()
            .unwrap()
            .get(&assembly)
            .and_then(Image::copy)
    }

    fn cache_image(&self, assembly: [u8; 32], image: &Image) {
        if let Some(copy) = image.copy() {
            let mut resolved = self.resolved.lock().unwrap();
            if resolved.len() >= RESOLVED_CACHE_LIMIT && !resolved.contains_key(&assembly) {
                resolved.clear();
            }
            resolved.insert(assembly, copy);
        }
    }
}

impl Images for Stores {
    fn remember_description(
        &self,
        assembly: [u8; 32],
        ready: &super::session::PlaceReady,
    ) -> io::Result<()> {
        let describe_hash =
            ContentHash::of_parts("hirsel.describe.v1", [ready.describe.as_slice()]);
        if self
            .remembered_descriptions
            .lock()
            .unwrap()
            .get(&assembly)
            .is_some_and(|known| *known == describe_hash)
        {
            return Ok(());
        }
        let record = self.records.assembly(ContentHash(assembly))?;
        self.records.put_description(&record, &ready.describe)?;
        let mut remembered = self.remembered_descriptions.lock().unwrap();
        if remembered.len() >= RESOLVED_CACHE_LIMIT && !remembered.contains_key(&assembly) {
            remembered.clear();
        }
        remembered.insert(assembly, describe_hash);
        Ok(())
    }

    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        if let Some(edge) = self
            .edge
            .as_ref()
            .filter(|_| assembly == super::CERTS_ASSEMBLY)
        {
            return self.certs_host(edge);
        }
        if let Some(cached) = self.cached_image(assembly) {
            return Ok(cached);
        }
        let record = self
            .records
            .assembly(ContentHash(assembly))
            .map_err(|e| format!("assembly record: {e}"))?;
        let image = self.image(record)?;
        self.cache_image(assembly, &image);
        Ok(image)
    }

    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
        let record = self
            .records
            .for_image(ContentHash(digest))
            .map_err(|e| format!("assembly record: {e}"))?;
        let assembly = record.identity.0;
        if let Some(cached) = self.cached_image(assembly) {
            return Ok(cached);
        }
        let image = self.image(record)?;
        self.cache_image(assembly, &image);
        Ok(image)
    }

    fn collect(
        &self,
        keep: &BTreeSet<[u8; 32]>,
        reserved: &dyn Fn(ObjectKey) -> bool,
        checkpoint: &mut dyn FnMut(),
    ) -> io::Result<u64> {
        let mut assemblies = BTreeSet::new();
        let mut images = BTreeSet::new();
        let mut code = BTreeSet::new();
        for &root in keep {
            checkpoint();
            let record = match self.records.assembly(ContentHash(root)) {
                Ok(record) => record,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            assemblies.insert(record.identity);
            if !record.packed {
                images.insert(record.digest);
            }
            // A kept record whose recipe cannot be read stops the collection: what it
            // lists is unknown, so no code object may go.
            let recipe = record.read_recipe(&self.code)?;
            code.insert(key_of(ObjectKind::Recipe, record.recipe));
            code.extend(
                super::code_job::members(&recipe)
                    .into_iter()
                    .map(|(kind, object)| key_of(kind, object.hash)),
            );
        }
        self.resolved
            .lock()
            .unwrap()
            .retain(|assembly, _| assemblies.contains(&ContentHash(*assembly)));
        self.remembered_descriptions
            .lock()
            .unwrap()
            .retain(|assembly, _| assemblies.contains(&ContentHash(*assembly)));
        let removed = self.records.collect(&assemblies, &images, checkpoint)?;
        let code_removed = self.code.collect(
            |kind, hash| {
                checkpoint();
                let object = key_of(kind, hash);
                code.contains(&object) || reserved(object)
            },
            self.publication_grace,
        )?;
        Ok(removed + code_removed)
    }
}

fn key_of(kind: ObjectKind, hash: ContentHash) -> ObjectKey {
    ObjectKey { kind, hash }
}

fn env_grant(
    recipe: &hirsel_core_ir::release_recipe::Recipe,
) -> Option<hirsel_core_net::EnvPatterns> {
    use hirsel_core_ids::launch::GrantKind;
    match recipe
        .launch
        .grants
        .iter()
        .find(|grant| grant.kind == GrantKind::Env)?
        .values
        .as_slice()
    {
        [patterns] => hirsel_core_net::EnvPatterns::parse(patterns),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::objects::{
        AssembledArtifact, encode_test_describe, take_write_record_sync_dir_calls,
    };
    use crate::launcher::session::PlaceReady;
    use hirsel_core_driver::AssemblyRecord;
    use hirsel_core_driver::test_fixtures::admission::Fixture;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    fn minimal_hmod(coreir: ContentHash, text_seed: u8) -> Vec<u8> {
        hirsel_mod::Image {
            header: hirsel_mod::Header {
                target: hirsel_core_layout::Target::X86_64Linux,
                backend: hirsel_mod::Backend::Cranelift,
                policy: 0,
                abi: hirsel_mod::abi(),
                compiler: ContentHash([0xa2; 32]),
                coreir,
                text_align: 64,
                data_align: 64,
                density: hirsel_mod::Density::Packed,
            },
            text: vec![text_seed; 16],
            data: vec![0; 8],
            imports: Vec::new(),
            text_fixups: Vec::new(),
            data_fixups: Vec::new(),
            entries: Vec::new(),
            spans: Vec::new(),
            cfi: Vec::new(),
            sites: Vec::new(),
            names: Vec::new(),
        }
        .encode()
    }

    fn publish_packed_fixture(stores: &Stores, text_seed: u8) -> (AssemblyRecord, Vec<u8>) {
        let fixture = Fixture::leaf();
        for (key, bytes) in &fixture.objects {
            stores.code.put(key.kind, bytes).unwrap();
        }
        let recipe_ref = stores
            .code
            .put(ObjectKind::Recipe, &fixture.recipe.encode())
            .unwrap();
        let module_bytes = minimal_hmod(recipe_ref.hash, text_seed);
        let decoded_limit =
            hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
        let record = AssemblyRecord::new_packed(
            recipe_ref,
            ContentHash([text_seed; 32]),
            decoded_limit,
            &module_bytes,
        );
        stores
            .records()
            .put_assembly(&record, AssembledArtifact::Packed(&module_bytes))
            .unwrap();
        (record, module_bytes)
    }

    fn place_ready(describe: Vec<u8>) -> PlaceReady {
        PlaceReady {
            version: 1,
            store_hi: 0,
            store_lo: 1,
            release: vec![0; 32],
            ready_ns: 0,
            ingress_sockets: 0,
            read: Vec::new(),
            describe,
        }
    }

    #[test]
    fn stores_resolve_caches_by_assembly_and_invalidates_on_collect() {
        let dir = tempfile::tempdir().unwrap();
        let stores =
            Stores::open(hirsel_compiler_id::IDENTITY, dir.path(), Duration::ZERO).unwrap();
        let (first, _) = publish_packed_fixture(&stores, 0xaa);
        let (second, _) = publish_packed_fixture(&stores, 0xbb);

        let img1 = stores.resolve(first.identity.0).unwrap();
        assert_eq!(img1.digest, first.digest.0);
        assert_eq!(img1.assembly, first.identity.0);
        assert_eq!(stores.resolve_loads.load(Ordering::Relaxed), 1);

        let img2 = stores.resolve(first.identity.0).unwrap();
        let img3 = stores.resolve(first.identity.0).unwrap();
        assert_eq!(img2.digest, first.digest.0);
        assert_eq!(img3.digest, first.digest.0);
        assert_eq!(
            stores.resolve_loads.load(Ordering::Relaxed),
            1,
            "second and third Stores::resolve for same assembly must hit cache"
        );

        let other = stores.resolve(second.identity.0).unwrap();
        assert_eq!(other.digest, second.digest.0);
        assert_eq!(stores.resolve_loads.load(Ordering::Relaxed), 2);
        let _ = stores.resolve(second.identity.0).unwrap();
        assert_eq!(stores.resolve_loads.load(Ordering::Relaxed), 2);

        let keep = BTreeSet::from([second.identity.0]);
        stores.collect(&keep, &|_| false, &mut || {}).unwrap();

        assert!(
            stores.resolve(first.identity.0).is_err(),
            "evicted assembly must never be served stale from cache"
        );
        let still_kept = stores.resolve(second.identity.0).unwrap();
        assert_eq!(still_kept.digest, second.digest.0);
        assert_eq!(
            stores.resolve_loads.load(Ordering::Relaxed),
            2,
            "kept assembly should remain cached across collect"
        );
    }

    #[test]
    fn stores_remember_description_memoizes_and_still_refuses_tamper() {
        let dir = tempfile::tempdir().unwrap();
        let stores =
            Stores::open(hirsel_compiler_id::IDENTITY, dir.path(), Duration::ZERO).unwrap();
        let (record, _) = publish_packed_fixture(&stores, 0xcc);

        let describe = encode_test_describe(record.digest.0, 1 << 16);
        let ready = place_ready(describe);
        stores
            .remember_description(record.identity.0, &ready)
            .unwrap();

        let _ = take_write_record_sync_dir_calls();
        stores
            .remember_description(record.identity.0, &ready)
            .unwrap();
        assert_eq!(
            take_write_record_sync_dir_calls(),
            0,
            "memoized remember_description must not sync_dir"
        );

        let mut bad_digest = record.digest.0;
        bad_digest[0] ^= 0xff;
        let tampered = place_ready(encode_test_describe(bad_digest, 1 << 16));
        let err = stores
            .remember_description(record.identity.0, &tampered)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        stores
            .collect(&BTreeSet::new(), &|_| false, &mut || {})
            .unwrap();
        let evicted = stores
            .remember_description(record.identity.0, &ready)
            .unwrap_err();
        assert_eq!(evicted.kind(), io::ErrorKind::NotFound);
    }
}
