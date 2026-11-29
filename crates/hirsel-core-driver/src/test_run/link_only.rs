//! Build the selected test executables without launching them.
use super::{ReleaseLaunch, Runner, TestLaunch, session::configure};
use crate::{CheckProduct, NativeOptions, NativeStop};
use hirsel_core_ids::DefPath;
use hirsel_core_layout::Target;
use hirsel_pkg::package_dir::TestRuns;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

/// A test linked while the product was held, or its published release
/// recipe still to assemble.
pub struct Staged(Artifact);

enum Artifact {
    Linked(PathBuf, String),
    Release(ReleaseLaunch),
}

pub fn stage(
    product: &CheckProduct,
    options: &NativeOptions,
    runs: &TestRuns,
    test: &DefPath,
) -> Result<Staged, NativeStop> {
    let options = configure(product, runs, options, test, false, false, false)?;
    if options.llvm_release() {
        return product
            .publish_link_only(test, &options)
            .map(|release| Staged(Artifact::Release(release)));
    }
    let TestLaunch::Run(_, executable) = product.test_launch(
        test,
        &options,
        &Runner::Native,
        None,
        true,
        None,
        None,
        None,
        None,
    )?
    else {
        unreachable!("link-only tests have no pass cache");
    };
    Ok(Staged(Artifact::Linked(executable, options.target)))
}

impl Staged {
    pub fn link(self) -> Result<(), NativeStop> {
        let (executable, target) = match self.0 {
            Artifact::Linked(executable, target) => (executable, target),
            Artifact::Release(release) => {
                let target = release.target().to_owned();
                let built = release.assemble()?;
                (std::fs::canonicalize(&built.executable)?, target)
            }
        };
        match Target::from_triple(&target) {
            Some(Target::Aarch64Darwin) => {
                hirsel_native_link::native_debug::macho_structure(&executable)?
            }
            Some(Target::X86_64Linux | Target::Aarch64Linux) => {}
            Some(Target::Aarch64Ios | Target::Aarch64IosSim) | None => {
                return Err(NativeStop::Entry(format!("unsupported target {target}")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "link_only/archive_laws.rs"]
mod archive_laws;
