//! Installation authority kept by the launcher that owns a serving pool.
use super::host::backing;
use super::{Bindings, Config, ContentHash, Installed, Loader, Refusal};

use hirsel_mod::{Module, ServingRecipe};
use std::sync::{Arc, Weak};

#[cfg(test)]
#[path = "tests/serving.rs"]
mod tests;

pub(crate) struct Place {
    recipe: ServingRecipe,
    class_install: usize,
    bindings: Weak<Bindings>,
}

/// Holds the checked registration and pins its admitted image for either executor.
pub struct ServingInstallation {
    root: ContentHash,
    bindings: Arc<Bindings>,
    class_install: usize,
}

impl ServingInstallation {
    pub fn release(&self) -> ContentHash {
        self.root
    }

    /// Host entry in the process-entry ABI, pinned through this installation.
    pub fn class_install(&self) -> usize {
        self.class_install
    }

    pub fn bindings(&self) -> &Arc<Bindings> {
        &self.bindings
    }
}

/// Pins the Prepare wrapper and its binding table through the last Unit.
pub struct PrepareInstallation {
    prepare: usize,
    bindings: Arc<Bindings>,
}

impl PrepareInstallation {
    pub fn prepare(&self) -> usize {
        self.prepare
    }

    pub fn bindings(&self) -> &Arc<Bindings> {
        &self.bindings
    }
}

pub struct ServingInstaller {
    loader: Loader,
}

impl ServingInstaller {
    /// Create a native serving pool. A guest Loader designation only receives
    /// the ordinary loader, even when its code lives in these same bands. A
    /// pool is shared between owners, so its mask never admits `Exec`: a Place
    /// that runs child processes is served in its own process.
    pub fn new(config: Config) -> Result<Self, Refusal> {
        if config.band_bytes == 0 || config.mask.admits(hirsel_mod::Class::Exec) {
            return Err(Refusal::Unsupported);
        }
        Ok(Self {
            loader: Loader::new(config)?,
        })
    }

    pub fn loader(&self) -> &Loader {
        &self.loader
    }

    /// Install the exact image the launcher assembled from the admitted recipe.
    /// Release admission verifies the Runner provenance of its private calls.
    pub fn install(
        &self,
        bytes: &[u8],
        assembly_digest: ContentHash,
    ) -> Result<Installed, Refusal> {
        Self::check_digest(bytes, assembly_digest)?;
        let module = Module::parse(bytes).map_err(Refusal::Malformed)?;
        self.install_module(&module, assembly_digest)
    }

    fn check_digest(bytes: &[u8], assembly_digest: ContentHash) -> Result<(), Refusal> {
        if hirsel_mod::digest(bytes) != assembly_digest {
            return Err(Refusal::NotAdmitted);
        }
        Ok(())
    }

    fn install_module(
        &self,
        module: &Module<'_>,
        assembly_digest: ContentHash,
    ) -> Result<Installed, Refusal> {
        self.loader
            .load_module(module, assembly_digest, None, true, Some(self))
            .map(Installed)
    }

    pub fn install_prepare(
        &self,
        recipe: &hirsel_mod::PrepareRecipe,
        bytes: &[u8],
        assembly_digest: ContentHash,
    ) -> Result<PrepareInstallation, Refusal> {
        let module = Module::parse(bytes).map_err(Refusal::Malformed)?;
        if module.header.coreir != recipe.root {
            return Err(Refusal::Mismatch("release recipe"));
        }
        if module.serving_factory().map_err(Refusal::Malformed)?
            != Some(recipe.factory.descriptor())
        {
            return Err(Refusal::Mismatch("serving factory"));
        }
        let entry = module
            .entry(&recipe.entry.member)
            .filter(|entry| {
                entry.role == hirsel_mod::EntryRole::Prepare
                    && entry.signature == recipe.entry.signature
                    && entry.waits == recipe.entry.waits
            })
            .ok_or(Refusal::Mismatch("Prepare entry"))?;
        if module.descriptor(&entry).map_err(Refusal::Malformed)?
            != Some(recipe.entry.descriptor.descriptor())
        {
            return Err(Refusal::Mismatch("Prepare descriptor"));
        }
        Self::check_digest(bytes, assembly_digest)?;
        let installed = self.install_module(&module, assembly_digest)?;
        let bindings = installed.directory(&module)?.ok_or(Refusal::NoEntry)?;
        Ok(PrepareInstallation {
            prepare: installed.0.text + entry.text as usize,
            bindings: Arc::new(bindings),
        })
    }

    /// The installation of `assembly_digest` whose directory a cold
    /// [`Self::install_place`] checked against exactly `recipe`, while a generation
    /// still holds it. It reads no module: the loader authorizes the live image
    /// under the current quarantine and publication. `None` when there is no such
    /// directory, so the caller installs cold and gets that path's refusals.
    pub fn live_place(
        &self,
        recipe: &ServingRecipe,
        assembly_digest: ContentHash,
    ) -> Result<Option<ServingInstallation>, Refusal> {
        let shared = &*self.loader.0;
        let mut slab = shared.slab.lock().unwrap();
        let _ = shared.reclaim(&mut slab);
        let Some(place) = slab.places.get(&assembly_digest) else {
            return Ok(None);
        };
        let Some(bindings) = place.bindings.upgrade() else {
            slab.places.remove(&assembly_digest);
            return Ok(None);
        };
        if place.recipe != *recipe {
            return Ok(None);
        }
        let class_install = place.class_install;
        if slab.quarantined.contains(&assembly_digest) {
            return Err(Refusal::Quarantined);
        }
        // The directory pins its image, so it is the digest's live image.
        let image = bindings.image().0.clone();
        let live = slab
            .images
            .get(&assembly_digest)
            .and_then(|held| held.1.upgrade());
        if !live.is_some_and(|live| Arc::ptr_eq(&live, &image)) {
            return Ok(None);
        }
        let image = shared.settled(slab, image, true)?;
        Ok(Some(ServingInstallation {
            root: recipe.root,
            class_install: image.text + class_install,
            bindings,
        }))
    }

    /// Install the module `assembly_digest` names from `source`, checking its
    /// package identities before publishing the image to the serving pool. Its
    /// head and table must compose to that digest; the blocks whose entries equal
    /// the pool's base (the verified bytes of the last edit-density install, while
    /// that image is live and unquarantined) are taken from the base, and every
    /// other block is read and checked. Assembled edit-density bytes become the
    /// next base; a packed module, which no edit relinks, leaves the pool none.
    pub fn install_place(
        &self,
        recipe: &ServingRecipe,
        source: &(impl hirsel_mod::Source + ?Sized),
        assembly_digest: ContentHash,
    ) -> Result<ServingInstallation, Refusal> {
        // The base's image stays pinned while its blocks are taken.
        let (base, pin) = {
            let mut slab = self.loader.0.slab.lock().unwrap();
            let base = slab
                .base
                .take()
                .filter(|base| !slab.quarantined.contains(&base.digest()));
            let pin = base.as_ref().and_then(|base| {
                slab.images
                    .get(&base.digest())
                    .and_then(|(_, image)| image.upgrade())
            });
            (base.filter(|_| pin.is_some()), pin)
        };
        let map_refused = |refused| match refused {
            hirsel_mod::Refused::Digest => Refusal::NotAdmitted,
            hirsel_mod::Refused::Malformed(malformed) => Refusal::Malformed(malformed),
            hirsel_mod::Refused::Read(kind) => Refusal::Read(kind),
        };
        let mut create_failed = false;
        let assembled = hirsel_mod::assemble_file(source, assembly_digest, base, || {
            backing::create_file().map_err(|err| {
                create_failed = true;
                err
            })
        });
        let mut assembly = match assembled {
            Ok(assembly) => assembly,
            Err(hirsel_mod::Refused::Read(_)) if create_failed => {
                // Restricted environments without a writable temporary directory still
                // admit modules, without retaining heap bytes in `slab.base`.
                let assembly =
                    hirsel_mod::assemble(source, assembly_digest, None).map_err(map_refused)?;
                drop(pin);
                return self.place(recipe, assembly.module.bytes(), assembly_digest, None);
            }
            Err(refused) => return Err(map_refused(refused)),
        };
        drop(pin);
        let mapped = backing::MappedFile::map(assembly.module.file(), assembly.module.len())
            .map_err(|err| Refusal::Read(err.kind()))?;
        let edit = hirsel_mod::Header::read(mapped.as_bytes())
            .is_ok_and(|header| header.density == hirsel_mod::Density::Edit);
        let mut parsed_ok = false;
        let installation = self.place_checked(
            recipe,
            mapped.as_bytes(),
            assembly_digest,
            assembly.delta.as_ref(),
            &mut parsed_ok,
        );
        drop(mapped);
        if parsed_ok {
            assembly.module.mark_validated();
        }
        if !edit {
            backing::advise_cold(assembly.module.file());
        }
        // The bytes are verified whatever the recipe checks said; a later take
        // uses them only while this digest's image is live.
        let mut slab = self.loader.0.slab.lock().unwrap();
        if edit && !slab.quarantined.contains(&assembly_digest) {
            slab.base = Some(assembly.module);
        }
        installation
    }

    #[cfg(test)]
    pub(crate) fn base_meta(&self) -> Option<(ContentHash, usize, Option<bool>)> {
        self.loader
            .0
            .slab
            .lock()
            .unwrap()
            .base
            .as_ref()
            .map(|base| {
                (
                    base.digest(),
                    base.len(),
                    backing::has_mapped_inode(base.file()),
                )
            })
    }

    fn place(
        &self,
        recipe: &ServingRecipe,
        bytes: &[u8],
        assembly_digest: ContentHash,
        delta: Option<&hirsel_mod::VerifiedDelta>,
    ) -> Result<ServingInstallation, Refusal> {
        let mut parsed_ok = false;
        self.place_checked(recipe, bytes, assembly_digest, delta, &mut parsed_ok)
    }

    fn place_checked(
        &self,
        recipe: &ServingRecipe,
        bytes: &[u8],
        assembly_digest: ContentHash,
        delta: Option<&hirsel_mod::VerifiedDelta>,
        parsed_ok: &mut bool,
    ) -> Result<ServingInstallation, Refusal> {
        let module = match delta {
            Some(delta) => Module::parse_incremental(bytes, delta),
            None => Module::parse(bytes),
        }
        .map_err(Refusal::Malformed)?;
        *parsed_ok = true;
        if module.header.coreir != recipe.root {
            return Err(Refusal::Mismatch("release recipe"));
        }
        if module.registration().map_err(Refusal::Malformed)?
            != Some(recipe.registration.descriptor())
        {
            return Err(Refusal::Mismatch("registration"));
        }
        if module.serving_factory().map_err(Refusal::Malformed)?
            != Some(recipe.factory.descriptor())
        {
            return Err(Refusal::Mismatch("serving factory"));
        }
        if module
            .binding_table()
            .map_err(Refusal::Malformed)?
            .and_then(|table| table.schema)
            != Some(recipe.schema)
        {
            return Err(Refusal::Mismatch("Store schema"));
        }
        let install = module
            .entry(&recipe.install.member)
            .filter(|entry| {
                entry.role == hirsel_mod::EntryRole::ClassInstall
                    && entry.signature == recipe.install.signature
                    && entry.waits == recipe.install.waits
            })
            .ok_or(Refusal::Mismatch("class Install entry"))?;
        if module.descriptor(&install).map_err(Refusal::Malformed)?
            != Some(recipe.install.descriptor.descriptor())
        {
            return Err(Refusal::Mismatch("class Install descriptor"));
        }
        let installed = self.install_module(&module, assembly_digest)?;
        let mut slab = self.loader.0.slab.lock().unwrap();
        if slab.quarantined.contains(&assembly_digest) {
            return Err(Refusal::Quarantined);
        }
        let cached = slab
            .places
            .get(&assembly_digest)
            .filter(|place| place.recipe == *recipe)
            .and_then(|place| place.bindings.upgrade());
        let bindings = match cached {
            Some(bindings) => bindings,
            None => {
                let bindings = Arc::new(installed.directory(&module)?.ok_or(Refusal::NoEntry)?);
                slab.places.insert(
                    assembly_digest,
                    Place {
                        recipe: recipe.clone(),
                        class_install: install.text as usize,
                        bindings: Arc::downgrade(&bindings),
                    },
                );
                bindings
            }
        };
        drop(slab);
        Ok(ServingInstallation {
            root: recipe.root,
            class_install: installed.0.text + install.text as usize,
            bindings,
        })
    }
}
