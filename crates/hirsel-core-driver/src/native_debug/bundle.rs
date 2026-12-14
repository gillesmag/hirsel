//! Produce a checked program's debug bundle (docs/debug-bundle.md).
//!
//! The bundle is made from the units a build of the same entry and target
//! reaches. No build reads it, and it is no input of a code address.
use crate::CheckProduct;
use crate::instances::{InstanceSet, Units};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::Identity;
use hirsel_core_ir::debug_bundle::{DebugBundle, DebugMap};
use hirsel_core_ir::source::SourceMap;
use std::io::{self, Seek as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

/// What a file name gains to name the bundle written beside it.
pub const SUFFIX: &str = ".hirsel-debug";

/// The bundle `hirsel build` writes beside the output `output`.
pub fn beside(output: &Path) -> PathBuf {
    let mut name = output.as_os_str().to_owned();
    name.push(SUFFIX);
    PathBuf::from(name)
}

/// The compact units and source snapshot needed to write a debug bundle after checking.
pub struct Prepared {
    compiler: ContentHash,
    revision: ContentHash,
    target: String,
    root: Identity,
    units: Units,
    sources: SourceMap,
}

impl Prepared {
    pub fn finish(self) -> io::Result<DebugBundle> {
        let (module, function) = self.units.joined(&self.root)?;
        drop(self.units);
        Ok(DebugBundle {
            compiler: self.compiler,
            revision: self.revision,
            target: self.target,
            entry: self.root,
            map: DebugMap::of(&module),
            module,
            function,
            sources: self.sources,
        })
    }
}

pub trait BundleProduct {
    /// The debug bundle of `entry` for the target of triple `target`.
    fn debug_bundle(&self, entry: &DefPath, limit: usize, target: &str) -> io::Result<DebugBundle>;

    /// Capture the source rows and units the join reads, releasing its references
    /// to checked definitions before the caller starts linking.
    fn prepare_debug_bundle(
        &self,
        entry: &DefPath,
        limit: usize,
        target: &str,
    ) -> io::Result<Prepared>;
}

impl BundleProduct for CheckProduct {
    fn debug_bundle(&self, entry: &DefPath, limit: usize, target: &str) -> io::Result<DebugBundle> {
        self.prepare_debug_bundle(entry, limit, target)?.finish()
    }

    fn prepare_debug_bundle(
        &self,
        entry: &DefPath,
        limit: usize,
        target: &str,
    ) -> io::Result<Prepared> {
        let layout = hirsel_core_layout::Target::from_triple(target).ok_or_else(|| {
            io::Error::other(format!("PROG-6: `target` names no target {target}"))
        })?;
        let root = Identity::plain(entry.clone());
        // A build makes its bundle beside the units it compiled, so this walk
        // keeps each unit as its compact recipe and the join decodes one at a
        // time: the bundle holds the joined program and no second copy of it.
        let mut instances = InstanceSet::for_reach().for_target(Some(layout));
        let reached = self
            .instances_into(
                [root.clone()],
                crate::InstanceLimit::native(limit),
                &mut instances,
            )
            .map_err(|stop| io::Error::other(stop.resource_message()))?;
        self.bind_foreign_addresses(&mut instances, crate::InstanceLimit::native(limit))?;
        let mut items = std::collections::BTreeSet::new();
        for identity in &reached {
            items.extend(instances.items(identity)?);
        }
        let rows = self.source_rows(&items.into_iter().collect::<Vec<_>>())?;
        let sources = self.source_map(&rows)?;
        instances.drop_products();
        let units = Units::new(reached, instances);
        let revision = units
            .revision(&root)
            .ok_or_else(|| io::Error::other(format!("{entry} has no code revision")))?;
        Ok(Prepared {
            compiler: self.compiler.0,
            revision,
            target: target.to_owned(),
            root,
            units,
            sources,
        })
    }
}

/// The portable program is staged before assembly, which needs neither the
/// checked program nor its debug map in memory. Publish only the complete pair.
pub struct Staged {
    file: tempfile::NamedTempFile,
    path: PathBuf,
    native_length_at: Option<u64>,
}

impl Staged {
    pub fn new(path: &Path, bundle: &DebugBundle, native: bool) -> io::Result<Self> {
        let mut file = tempfile::NamedTempFile::new_in(crate::executable::output_directory(path)?)?;
        let mut out = io::BufWriter::new(file.as_file_mut());
        let native_length_at = if native {
            Some(bundle.stage_native(&mut out)?)
        } else {
            bundle.write_to(&mut out)?;
            None
        };
        out.flush()?;
        drop(out);
        Ok(Self {
            file,
            path: path.to_owned(),
            native_length_at,
        })
    }

    pub fn publish(mut self, debug: Option<&Path>) -> io::Result<()> {
        let file = self.file.as_file_mut();
        if let Some(length_at) = self.native_length_at {
            let path = debug
                .ok_or_else(|| io::Error::other("release executable has no detached DWARF"))?;
            let length = io::copy(&mut std::fs::File::open(path)?, file)?;
            file.seek(io::SeekFrom::Start(length_at))?;
            file.write_all(&length.to_le_bytes())?;
        }
        file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        let (_, staged) = self.file.into_parts();
        crate::executable::publish_output(&staged, &self.path)?;
        staged.keep()?;
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn bundle_keeps_exact_sources_after_releasing_checked_definitions() {
        let dir = tempfile::tempdir().unwrap();
        let source = "fn next(x: u64) -> u64 { x + 1u64 }\nfn entry() -> u64 { next(41u64) }";
        let product = crate::Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                crate::tests::request(source, dir.path()),
                &mut crate::Meter::new(false),
            )
            .unwrap();
        let entry = DefPath::from_full("app@1/main/entry").unwrap();
        let unit = Arc::downgrade(&product.definitions[&entry]);
        let prepared = product
            .prepare_debug_bundle(&entry, 32, "x86_64-unknown-linux-gnu")
            .unwrap();
        let identity = Identity::plain(entry.clone());
        let reached = product
            .units([identity.clone()], crate::InstanceLimit::fixed(32))
            .unwrap();
        let (expected, function) =
            hirsel_core_materialize::join(&reached.modules().unwrap(), &identity).unwrap();
        let sources = product.native_sources(&expected.items).unwrap();
        let revision = reached.revision(&identity).unwrap();
        drop(reached);
        drop(product);
        assert!(
            unit.upgrade().is_none(),
            "joining the bundle retained the checked definition"
        );
        let bundle = prepared.finish().unwrap();
        assert_eq!((bundle.revision, bundle.function), (revision, function));
        assert_eq!(bundle.sources, sources);
        assert_eq!(bundle.module, expected);
        assert_eq!(bundle.map, DebugMap::of(&expected));
        let path = dir.path().join("app.hirsel-debug");
        let staged = Staged::new(&path, &bundle, false).unwrap();
        assert!(!path.exists());
        staged.publish(None).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), bundle.encode().unwrap());
    }
}
