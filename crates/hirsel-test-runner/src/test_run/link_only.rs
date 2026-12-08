//! Build the selected test executables without launching them.
use super::StagedBatch;
use super::{Runner, StagedBuild, TestLaunch, TestProduct, selection::configure};
use hirsel_core_driver::{Backend, CheckProduct, NativeOptions, NativeStop};
use hirsel_core_ids::DefPath;
use hirsel_core_layout::Target;
use hirsel_pkg::package_dir::TestRuns;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

/// Stage and link all selected tests, sharing object emission and link caches
/// across the batch and linking in parallel across `hirsel_guard::jobs()`.
pub fn link_all(
    product: Arc<CheckProduct>,
    options: &NativeOptions,
    runs: &TestRuns,
    tests: &[DefPath],
) -> Vec<Result<(), NativeStop>> {
    let trace = hirsel_meter::trace::enabled();
    let rss_mb = || hirsel_host_tools::resident_bytes() / (1024 * 1024);
    let run = || {
        if matches!(options.backend, Backend::Llvm) {
            let t0 = std::time::Instant::now();
            let mut shared = StagedBatch::default();
            let batch = tests.len() > 1;
            let mut staged = Vec::with_capacity(tests.len());
            if batch && !options.codegen.optimized() {
                if let Some((first, rest)) = tests.split_first() {
                    staged.push(stage_one_llvm_objects(
                        &product,
                        options,
                        runs,
                        first,
                        &shared.objects,
                    ));
                    if !rest.is_empty() {
                        let tail = hirsel_guard::in_order(rest.to_vec(), |test| {
                            Ok::<_, std::io::Error>(stage_one_llvm_objects(
                                &product,
                                options,
                                runs,
                                &test,
                                &shared.objects,
                            ))
                        })
                        .expect("in_order task returns Ok");
                        staged.extend(tail);
                    }
                }
            } else {
                for test in tests {
                    staged.push(stage_one(
                        &product,
                        options,
                        runs,
                        test,
                        batch.then_some(&mut shared),
                    ));
                }
            }
            let t_stage = t0.elapsed();
            let rss_stage = rss_mb();
            drop(product);
            hirsel_core_driver::working_sets::release_unused_pages();
            let rss_handoff = rss_mb();
            let t1 = std::time::Instant::now();
            if batch {
                let object_builds: Vec<_> = staged
                    .iter()
                    .filter_map(|item| match item {
                        Ok(Staged(Artifact::Llvm(build))) => match build.as_ref() {
                            StagedBuild::Objects(objects) => Some(objects),
                            StagedBuild::Release(_) => None,
                        },
                        _ => None,
                    })
                    .collect();
                if let Err(error) = shared.objects.pre_emit_and_release(&object_builds) {
                    return (0..staged.len())
                        .map(|_| Err(NativeStop::Link(error.to_string())))
                        .collect();
                }
            }
            let t_emit = t1.elapsed();
            let rss_emit = rss_mb();
            let t2 = std::time::Instant::now();
            let results = hirsel_guard::in_order(staged, |item| {
                Ok::<_, std::io::Error>(item.and_then(Staged::link))
            })
            .expect("in_order task returns Ok");
            if trace {
                eprintln!(
                    "link-batch llvm tests={} stage={:.2}s ({}MB->{}MB) pre_emit={:.2}s ({}MB) link={:.2}s ({}MB)",
                    tests.len(),
                    t_stage.as_secs_f64(),
                    rss_stage,
                    rss_handoff,
                    t_emit.as_secs_f64(),
                    rss_emit,
                    t2.elapsed().as_secs_f64(),
                    rss_mb(),
                );
            }
            return results;
        }
        // Cranelift development batches: warm shared views and common instance
        // records on the first test, stage the remaining tests in parallel
        // across `hirsel_guard::jobs()`, drop `CheckProduct`, then link all
        // tests in parallel.
        let t0 = std::time::Instant::now();
        let batch = tests.len() > 1;
        if batch && !options.codegen.optimized() {
            let shared = StagedBatch::default();
            let mut staged = Vec::with_capacity(tests.len());
            if let Some((first, rest)) = tests.split_first() {
                staged.push(stage_one_cranelift_objects(
                    &product,
                    options,
                    runs,
                    first,
                    &shared.objects,
                ));
                hirsel_core_driver::working_sets::release_unused_pages();
                if !rest.is_empty() {
                    let tail = hirsel_guard::in_order(rest.to_vec(), |test| {
                        Ok::<_, std::io::Error>(stage_one_cranelift_objects(
                            &product,
                            options,
                            runs,
                            &test,
                            &shared.objects,
                        ))
                    })
                    .expect("in_order task returns Ok");
                    staged.extend(tail);
                }
            }
            let t_stage = t0.elapsed();
            let rss_stage = rss_mb();
            drop(product);
            hirsel_core_driver::working_sets::release_unused_pages();
            let rss_handoff = rss_mb();
            let object_builds: Vec<_> = staged
                .iter()
                .filter_map(|item| match item {
                    Ok(Staged(Artifact::Llvm(build))) => match build.as_ref() {
                        StagedBuild::Objects(objects) => Some(objects),
                        StagedBuild::Release(_) => None,
                    },
                    _ => None,
                })
                .collect();
            if let Err(error) = shared.objects.pre_emit_and_release(&object_builds) {
                return (0..staged.len())
                    .map(|_| Err(NativeStop::Link(error.to_string())))
                    .collect();
            }
            let t1 = std::time::Instant::now();
            let results = hirsel_guard::in_order(staged, |item| {
                Ok::<_, std::io::Error>(item.and_then(Staged::link))
            })
            .expect("in_order task returns Ok");
            if trace {
                eprintln!(
                    "link-batch cranelift tests={} stage={:.2}s ({}MB->{}MB) link={:.2}s ({}MB)",
                    tests.len(),
                    t_stage.as_secs_f64(),
                    rss_stage,
                    rss_handoff,
                    t1.elapsed().as_secs_f64(),
                    rss_mb(),
                );
            }
            return results;
        }
        let mut results = Vec::with_capacity(tests.len());
        for (index, test) in tests.iter().enumerate() {
            results.push(stage_one(&product, options, runs, test, None).and_then(Staged::link));
            if index == 0 || (index + 1).is_multiple_of(32) {
                hirsel_core_driver::working_sets::release_unused_pages();
            }
        }
        if trace {
            eprintln!(
                "link-batch cranelift tests={} total={:.2}s ({}MB)",
                tests.len(),
                t0.elapsed().as_secs_f64(),
                rss_mb(),
            );
        }
        drop(product);
        results
    };
    if tests.len() > 1 {
        hirsel_core_driver::working_sets::share_batch_links(run)
    } else {
        run()
    }
}

fn stage_one_cranelift_objects(
    product: &CheckProduct,
    options: &NativeOptions,
    runs: &TestRuns,
    test: &DefPath,
    objects: &hirsel_core_driver::native::StagedObjects,
) -> Result<Staged, NativeStop> {
    let options = configure(product, runs, options, test, false, false, false, None)?;
    TestProduct(product)
        .stage_link_only_objects(test, &options, objects)
        .map(|build| Staged(Artifact::Llvm(Box::new(build))))
}

fn stage_one_llvm_objects(
    product: &CheckProduct,
    options: &NativeOptions,
    runs: &TestRuns,
    test: &DefPath,
    objects: &hirsel_core_driver::native::StagedObjects,
) -> Result<Staged, NativeStop> {
    let options = configure(product, runs, options, test, false, false, false, None)?;
    TestProduct(product)
        .stage_link_only_objects(test, &options, objects)
        .map(|build| Staged(Artifact::Llvm(Box::new(build))))
}

fn stage_one(
    product: &CheckProduct,
    options: &NativeOptions,
    runs: &TestRuns,
    test: &DefPath,
    batch: Option<&mut StagedBatch>,
) -> Result<Staged, NativeStop> {
    let options = configure(product, runs, options, test, false, false, false, None)?;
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
        None,
    )?
    else {
        unreachable!("link-only tests have no pass cache");
    };
    Ok(Staged(Artifact::Linked(executable, options.target)))
}

fn check_structure(executable: &Path, target: &str) -> Result<(), NativeStop> {
    match Target::from_triple(target) {
        Some(Target::Aarch64Darwin) => {
            hirsel_native_link::native_debug::macho_structure(executable)?
        }
        Some(Target::X86_64Linux | Target::Aarch64Linux) => {}
        Some(Target::Aarch64Ios | Target::Aarch64IosSim) | None => {
            return Err(NativeStop::Entry(format!("unsupported target {target}")));
        }
    }
    Ok(())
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
        check_structure(&executable, &target)
    }
}
