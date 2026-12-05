//! Build the selected test executables without launching them.
use super::StagedBatch;
use super::{Runner, StagedBuild, TestLaunch, TestProduct, selection::configure};
use hirsel_core_driver::{Backend, CheckProduct, NativeOptions, NativeStop};
use hirsel_core_ids::DefPath;
use hirsel_core_layout::Target;
use hirsel_pkg::package_dir::TestRuns;
use std::path::PathBuf;

/// A test linked while the product was held, or its staged LLVM build still to
/// assemble after the checked product is dropped.
pub struct Staged(Artifact);

enum Artifact {
    Linked(PathBuf, String),
    Llvm(Box<StagedBuild>),
}

/// Stage each of `tests` while `product` is held, in order. Several LLVM tests
/// share one batch: development builds share the bodies they reach and each
/// release recipe waits by its stored root, so the staged set grows with the
/// reached code, not the test count (release-memory.md, "Many-test requests").
pub fn stage(
    product: &CheckProduct,
    options: &NativeOptions,
    runs: &TestRuns,
    tests: &[DefPath],
) -> Vec<Result<Staged, NativeStop>> {
    let mut shared = StagedBatch::default();
    let batch = tests.len() > 1;
    let mut staged = Vec::with_capacity(tests.len());
    for test in tests {
        staged.push(stage_one(
            product,
            options,
            runs,
            test,
            batch.then_some(&mut shared),
        ));
    }
    staged
}

fn stage_one(
    product: &CheckProduct,
    options: &NativeOptions,
    runs: &TestRuns,
    test: &DefPath,
    batch: Option<&mut StagedBatch>,
) -> Result<Staged, NativeStop> {
    let options = configure(product, runs, options, test, false, false, false)?;
    if matches!(options.backend, Backend::Llvm) {
        return TestProduct(product)
            .stage_link_only_llvm(test, &options, batch)
            .map(|build| Staged(Artifact::Llvm(Box::new(build))));
    }
    let TestLaunch::Run(_, executable, _, _) = TestProduct(product).test_launch(
        test,
        &options,
        &Runner::Native,
        None,
        true,
        None,
        None,
        false,
        None,
        false,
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
            Artifact::Llvm(build) => {
                let (built, options) = build.assemble_with_options()?;
                (std::fs::canonicalize(&built.executable)?, options.target)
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
