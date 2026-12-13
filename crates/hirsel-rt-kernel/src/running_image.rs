//! The file a process runs as its image. A linked executable's image is the kernel's
//! executable. A development slab's image is its script, which the slab host records here
//! before the slab's `main` runs, because the kernel's executable is then the shared host.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// A slab script's resolved path with the device and inode the slab host read it from.
pub struct SlabImage {
    pub path: PathBuf,
    pub dev: u64,
    pub ino: u64,
}

static SLAB: OnceLock<SlabImage> = OnceLock::new();

/// Record the slab script this process runs. Only the first record holds.
pub fn record_slab(image: SlabImage) {
    let _ = SLAB.set(image);
}

/// The slab script this process runs, when it runs one.
pub fn slab() -> Option<(&'static Path, u64, u64)> {
    SLAB.get()
        .map(|image| (image.path.as_path(), image.dev, image.ino))
}
