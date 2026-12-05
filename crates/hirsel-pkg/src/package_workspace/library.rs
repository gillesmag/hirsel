//! The source workspace a library root (`--libraries`) holds a package in.

use super::{CaptureBudget, Manifests, Workspace, identity, read_manifest};
use crate::package_dir::MANIFEST;
use crate::package_files::{Captured, open_directory};
use std::path::Path;

impl Workspace {
    /// The source workspace of a package a library root holds at `<programs>/<name>`. It
    /// stops at `programs`; when `programs` has no manifest, the packages it holds form the
    /// workspace, as in a partial tree the toolchain packer builds.
    pub(crate) fn discover_library(
        dir: &Path,
        programs: &Path,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let root = open_directory(programs)?;
        let boundary = identity(&root)?;
        let mut manifests = Manifests::new();
        if read_manifest(&root, programs)?.is_none() {
            let mut held = Vec::new();
            for entry in std::fs::read_dir(programs)? {
                let path = entry?.path();
                if path.join(MANIFEST).is_file()
                    && let Some(name) = path.file_name().and_then(|name| name.to_str())
                {
                    held.push(name.to_owned());
                }
            }
            held.sort();
            let manifest = format!("pkg_v1.Workspace(members: {held:?})\n");
            manifests.insert(
                boundary,
                Some(Captured {
                    bytes: manifest.into_bytes().into(),
                    identity: boundary,
                }),
            );
        }
        Self::discover_with_budget(
            dir,
            true,
            false,
            manifests,
            None,
            Some(boundary),
            &mut CaptureBudget::default(),
            false,
        )
    }
}
