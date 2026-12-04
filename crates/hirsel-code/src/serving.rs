//! Installation authority kept by the launcher that owns a serving pool.
use super::{Bindings, Config, ContentHash, Installed, Loader, Refusal};

use hirsel_mod::{Module, ServingRecipe};
use std::sync::Arc;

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

    /// Check the package identities before publishing the image to the serving pool.
    pub fn install_place(
        &self,
        recipe: &ServingRecipe,
        bytes: &[u8],
        assembly_digest: ContentHash,
    ) -> Result<ServingInstallation, Refusal> {
        let module = Module::parse(bytes).map_err(Refusal::Malformed)?;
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
        Self::check_digest(bytes, assembly_digest)?;
        let installed = self.install_module(&module, assembly_digest)?;
        let bindings = installed.directory(&module)?.ok_or(Refusal::NoEntry)?;
        Ok(ServingInstallation {
            root: recipe.root,
            class_install: installed.0.text + install.text as usize,
            bindings: Arc::new(bindings),
        })
    }
}
