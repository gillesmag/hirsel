//! Installation authority kept by the launcher that owns a serving pool.
use super::{Config, ContentHash, Installed, Loader, Refusal};

pub struct ServingInstaller {
    loader: Loader,
}

impl ServingInstaller {
    /// Create a native serving pool. A guest Loader designation only receives
    /// the ordinary loader, even when its code lives in these same bands.
    pub fn new(config: Config) -> Result<Self, Refusal> {
        if config.band_bytes == 0 {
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
        if hirsel_mod::digest(bytes) != assembly_digest {
            return Err(Refusal::NotAdmitted);
        }
        self.loader
            .load_image(bytes, assembly_digest, None, true, Some(self))
            .map(Installed)
    }
}
