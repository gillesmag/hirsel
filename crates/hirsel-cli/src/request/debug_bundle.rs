//! `hirsel debug bundle`, and the bundle `hirsel build` writes beside its
//! executable (docs/debug-bundle.md). No build step reads a bundle.
use hirsel_cli_args::{CompilerOption as Opt, Request};
use hirsel_core_driver::CheckProduct;
use hirsel_core_driver::native::NativeOptions;
use hirsel_core_driver::native_debug::bundle as debug_bundle;
use hirsel_core_ids::DefPath;
use std::path::{Path, PathBuf};

/// The `--out` of a `debug bundle` request, None for another command.
pub(super) fn out(
    command: &str,
    invocation: &mut Request<Opt>,
) -> Result<Option<PathBuf>, &'static str> {
    if command != "debug bundle" {
        return Ok(None);
    }
    invocation
        .options
        .extract_if(.., |option| matches!(option, Opt::DebugOut(_)))
        .find_map(|option| match option {
            Opt::DebugOut(path) => Some(PathBuf::from(path)),
            _ => None,
        })
        .ok_or("debug bundle requires --out FILE")
        .map(Some)
}

/// Write `entry`'s bundle to `out` and print its revision and path.
pub(super) fn answer(
    product: &CheckProduct,
    entry: Option<&DefPath>,
    target: &str,
    out: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let entry = entry.ok_or("debug bundle requires an entry")?;
    let limit = hirsel_core_driver::native::DEFAULT_INSTANCE_LIMIT;
    let bundle = product.debug_bundle(entry, limit, target)?;
    debug_bundle::write(out, &bundle)?;
    println!("{} {}", bundle.revision, out.display());
    Ok(())
}

/// The bundle of one build: its path beside the output, or none for a build
/// that writes no bundle.
pub(super) struct Beside(Option<PathBuf>);

impl Beside {
    pub(super) fn new(writes: bool, options: &NativeOptions) -> Self {
        Self(writes.then(|| debug_bundle::beside(&options.output)))
    }

    pub(super) fn stage(
        &self,
        product: &CheckProduct,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> std::io::Result<Option<debug_bundle::Staged>> {
        let Some(path) = &self.0 else { return Ok(None) };
        let bundle = product.debug_bundle(entry, options.instance_limit, &options.target)?;
        if options.optimize {
            debug_bundle::Staged::new(path, &bundle).map(Some)
        } else {
            debug_bundle::write(path, &bundle)?;
            Ok(None)
        }
    }

    pub(super) fn finish(
        &self,
        staged: Option<debug_bundle::Staged>,
        build: Option<&hirsel_core_driver::BuildProduct>,
    ) -> std::io::Result<()> {
        let Some(build) = build else {
            self.clear();
            return Ok(());
        };
        if let Some(staged) = staged {
            build
                .debug_file
                .as_deref()
                .ok_or_else(|| std::io::Error::other("release executable has no detached DWARF"))
                .and_then(|debug| staged.publish(debug))
                .inspect_err(|_| self.clear())?;
        }
        Ok(())
    }

    /// Leave no bundle beside an output the build did not deliver.
    pub(super) fn clear(&self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}
