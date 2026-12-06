//! Produce a checked program's debug bundle (docs/debug-bundle.md).
//!
//! The bundle is made from the units a build of the same entry and target
//! reaches. No build reads it, and it is no input of a code address.
use crate::CheckProduct;
use crate::instances::{InstanceSet, Units};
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
        // A build makes its bundle beside the units it compiled, so this walk
        // keeps each unit as its compact recipe and the join decodes one at a
        // time: the bundle holds the joined program and no second copy of it.
        let mut instances = InstanceSet::for_reach(true).for_target(Some(layout));
        let reached = self
            .instances_into([root.clone()], limit, &mut instances)
            .map_err(|stop| io::Error::other(stop.to_string()))?;
        self.bind_foreign_addresses(&mut instances)?;
        let units = Units::new(reached, instances);
        let revision = units
            .revision(&root)
            .ok_or_else(|| io::Error::other(format!("{entry} has no code revision")))?;
        let (module, function) = units.joined(&root)?;
        drop(units);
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

/// Write `bundle` to `path`, whole or not at all, a build output that is not
/// synced (`crate::executable::publish_output`).
pub fn write(path: &Path, bundle: &DebugBundle) -> io::Result<()> {
    crate::executable::deliver_with(path, 0o644, |file| {
        let mut out = io::BufWriter::new(file);
        bundle.write_to(&mut out)?;
        io::Write::flush(&mut out)
    })
}
