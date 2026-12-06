//! The launcher's content-addressed objects on disk: the code store's recipes and the
//! assembly records with their images. Each is named by the hash of its own content, so
//! keeping them is caching, not state (launch.md "The launcher").
use super::objects::Records;
use super::{Artifact, Image, ImageFile, Images};
use hirsel_core_driver::code_admission::ObjectKey;
use hirsel_core_driver::code_store::{CodeStore, ObjectKind};
use hirsel_core_ids::ContentHash;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::sync::Arc;

pub(crate) struct Stores {
    compiler: hirsel_core_ids::CompilerIdentity,
    publication_grace: std::time::Duration,
    records: Arc<Records>,
    code_root: std::path::PathBuf,
    code: CodeStore,
    /// The admission envelope its recipes were admitted under, which bounds their re-reads.
    admitted: hirsel_core_driver::code_admission::AdmissionLimits,
    edge: Option<Arc<super::EdgeHost>>,
}

impl Stores {
    /// The objects under `state`: assembly records and images in `objects`, recipes in the
    /// code store `code`.
    pub(crate) fn open(
        compiler: hirsel_core_ids::CompilerIdentity,
        state: &Path,
        publication_grace: std::time::Duration,
        admitted: hirsel_core_driver::code_admission::AdmissionLimits,
    ) -> io::Result<Self> {
        let objects = state.join("objects");
        std::fs::create_dir_all(&objects)?;
        Ok(Self {
            compiler,
            publication_grace,
            records: Arc::new(Records::open(&objects)?),
            code_root: state.join("code"),
            code: CodeStore::new(state.join("code")),
            admitted,
            edge: None,
        })
    }

    /// Serve `certs@1` from this installation's helper.
    pub(crate) fn host_edge(&mut self, edge: super::EdgeHost) {
        self.edge = Some(Arc::new(edge));
    }

    /// The `certs_host` helper as an image. Its digest is of the file as it is now, so a
    /// reinstalled toolchain is run as what it is.
    fn certs_host(&self, edge: &Arc<super::EdgeHost>) -> Result<Image, String> {
        let failed = |e: io::Error| format!("certs_host {}: {e}", edge.program.display());
        let mut file = std::fs::File::open(&edge.program).map_err(failed)?;
        let mut hash = hirsel_pkg::package_content::Sha256Writer::default();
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
            n_place,
            recording: false,
            prefix: Vec::new(),
            edge: Some(edge.clone()),
            env: None,
        })
    }
}

impl Stores {
    /// The assembly records, which admission writes and launches read.
    pub(crate) fn records(&self) -> Arc<Records> {
        self.records.clone()
    }
}

impl Stores {
    fn image(&self, record: hirsel_core_driver::AssemblyRecord) -> Result<Image, String> {
        let recipe = record
            .read_recipe(&self.code, &self.admitted)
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
                .open_module(record.identity, record.digest)
                .map_err(|e| format!("module: {e}"))?;
            let services = hirsel_core_driver::native::recipe_build::read_serve_services(
                &self.code,
                &recipe,
                self.compiler,
            )
            .map_err(|error| format!("packed launch config: {error}"))?;
            return Ok(Image {
                sealed: super::sealed::Entry::recipe(&recipe.launch.grants),
                services,
                artifact: Artifact::Packed(super::PackedRelease {
                    code: self.code_root.clone(),
                    root: hirsel_core_ir::release_recipe::ObjectRef {
                        hash: record.recipe,
                        len: record.recipe_len,
                    },
                    module,
                }),
                digest: record.digest.0,
                assembly: record.identity.0,
                n_place: recipe.launch.n_place,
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
        let declared = hirsel_launch::read_services(&verified)
            .map_err(|error| format!("image launch config: {error}"))?;
        Ok(Image {
            sealed: super::sealed::Entry::recipe(&recipe.launch.grants),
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
            n_place: recipe.launch.n_place,
            recording: record.recording,
            prefix: hirsel_core_driver::exec_launch::arguments(&recipe).collect(),
            edge: None,
            env: env_grant(&recipe),
        })
    }
}

impl Images for Stores {
    fn remember_description(
        &self,
        assembly: [u8; 32],
        ready: &super::session::PlaceReady,
    ) -> io::Result<()> {
        let record = self.records.assembly(ContentHash(assembly))?;
        self.records.put_description(&record, &ready.describe)
    }

    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        if let Some(edge) = self
            .edge
            .as_ref()
            .filter(|_| assembly == super::CERTS_ASSEMBLY)
        {
            return self.certs_host(edge);
        }
        let record = self
            .records
            .assembly(ContentHash(assembly))
            .map_err(|e| format!("assembly record: {e}"))?;
        self.image(record)
    }

    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
        let record = self
            .records
            .for_image(ContentHash(digest))
            .map_err(|e| format!("assembly record: {e}"))?;
        self.image(record)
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
            // A root that names no record keeps nothing more.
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
            let recipe = record.read_recipe(&self.code, &self.admitted)?;
            let key = key_of;
            code.insert(key(ObjectKind::Recipe, record.recipe));
            code.extend(recipe.groups.iter().map(|g| key(ObjectKind::Group, g.hash)));
            code.extend(recipe.packs.iter().map(|p| key(ObjectKind::Body, p.hash)));
            for pair in recipe.bodies.iter().filter(|pair| pair.pack.is_none()) {
                code.insert(key(ObjectKind::Body, pair.body.hash));
                code.insert(key(ObjectKind::Annex, pair.annex.hash));
            }
            code.extend(recipe.values.iter().map(|v| key(ObjectKind::Value, v.hash)));
            code.extend(
                recipe
                    .foreign_archives
                    .iter()
                    .map(|a| key(ObjectKind::ForeignArchive, a.hash)),
            );
        }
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

/// The patterns of `recipe`'s `Env` grant, as the image's entry binds them.
fn env_grant(
    recipe: &hirsel_core_ir::release_recipe::Recipe,
) -> Option<hirsel_core_net::EnvPatterns> {
    use hirsel_core_ir::release_recipe::GrantKind;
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
