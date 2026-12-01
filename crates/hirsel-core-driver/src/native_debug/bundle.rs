//! Produce a checked program's debug bundle (docs/debug-bundle.md).
//!
//! The bundle is made from the units a build of the same entry and target
//! reaches. No build reads it, and it is no input of a code address.
use crate::CheckProduct;
use hirsel_core_ids::DefPath;
use hirsel_core_ir::Identity;
use hirsel_core_ir::debug_bundle::{DebugBundle, DebugMap};
use std::io;
use std::path::{Path, PathBuf};

/// What a file name gains to name the bundle written beside it.
pub const SUFFIX: &str = ".hirsel-debug";

/// The bundle `hirsel build` writes beside the output `output`.
pub fn beside(output: &Path) -> PathBuf {
    let mut name = output.as_os_str().to_owned();
    name.push(SUFFIX);
    PathBuf::from(name)
}

impl CheckProduct {
    /// The debug bundle of `entry` for the target of triple `target`.
    pub fn debug_bundle(
        &self,
        entry: &DefPath,
        limit: usize,
        target: &str,
    ) -> io::Result<DebugBundle> {
        let layout = hirsel_core_layout::Target::from_triple(target).ok_or_else(|| {
            io::Error::other(format!("PROG-6: `target` names no target {target}"))
        })?;
        let root = Identity::plain(entry.clone());
        let units = self
            .units_for([root.clone()], limit, layout)
            .map_err(|stop| io::Error::other(stop.to_string()))?;
        let revision = units
            .revision(&root)
            .ok_or_else(|| io::Error::other(format!("{entry} has no code revision")))?;
        let (module, function) =
            hirsel_core_materialize::join(&units.modules()?, &root).map_err(io::Error::other)?;
        let sources = self.native_sources(&module.items)?;
        Ok(DebugBundle {
            compiler: self.compiler.0,
            revision,
            target: target.to_owned(),
            entry: root,
            map: DebugMap::of(&module),
            module,
            function,
            sources,
        })
    }
}

/// Write `bundle` to `path`, whole or not at all.
pub fn write(path: &Path, bundle: &DebugBundle) -> io::Result<()> {
    crate::executable::write(path, &bundle.encode()?, 0o644)
}
