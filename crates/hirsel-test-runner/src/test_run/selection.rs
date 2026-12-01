//! Which tests a request selects, each run of them, and each test's own run
//! configuration.
use super::SEED_ENV;
use crate::property_corpus;
use hirsel_core_driver::{CheckProduct, NativeOptions, NativeStop};
use hirsel_core_ids::{ContentHash, DefPath, PackageId};

/// Each run of `tests`: one round per seed, each round every test in order.
pub fn instances(
    tests: &[DefPath],
    sim: bool,
    seeds: u64,
    seed: Option<u64>,
    seed_base: u64,
) -> Vec<(DefPath, Option<u64>)> {
    let rounds = if tests.is_empty() { 0 } else { seeds };
    (0..rounds)
        .flat_map(|round| {
            let seed = sim.then_some(seed.unwrap_or(seed_base + round));
            tests.iter().map(move |test| (test.clone(), seed))
        })
        .collect()
}

pub fn select_tests(
    product: &CheckProduct,
    runs: &hirsel_pkg::package_dir::TestRuns,
    owner: Option<&PackageId>,
    filter: Option<&str>,
    exact: &[DefPath],
) -> Result<Vec<DefPath>, String> {
    let own_tests = || {
        product
            .tests()
            .filter(|path| owner.is_none_or(|owner| &path.0.package == owner))
    };
    runs.check_names(&own_tests().collect())?;
    Ok(own_tests()
        .filter(|path| {
            filter.is_none_or(|filter| path.to_string().contains(filter))
                && (exact.is_empty() || exact.contains(path))
        })
        .cloned()
        .collect())
}

/// Each test's own run configuration; one test's never changes another's.
pub(super) fn configure(
    product: &CheckProduct,
    runs: &hirsel_pkg::package_dir::TestRuns,
    options: &NativeOptions,
    test: &DefPath,
    seeded: bool,
    corpus: bool,
    replay: bool,
) -> Result<NativeOptions, NativeStop> {
    let mut test_options = options.for_test(runs, test);
    let mut grant_env = |name| {
        let env = test_options
            .env_patterns
            .get_or_insert_with(Default::default);
        if !env.covers(name) {
            env.extend(hirsel_core_net::EnvPatterns::parse(name).unwrap());
        }
        test_options.grant_mask |= 1 << hirsel_pkg::grant::kind("Env").unwrap();
    };
    if seeded || corpus {
        grant_env(SEED_ENV);
    }
    if corpus {
        grant_env(property_corpus::ENV);
    }
    if let Some(Ok(decl)) = product.test_entry(test) {
        let exec = decl
            .parameters
            .iter()
            .filter(|p| p.ty == "core@1/core/Exec")
            .count();
        if !replay {
            // Every grant this test's command line does not approve,
            // Exec then Foreign, each in parameter order.
            let mut refusals = Vec::new();
            for grant in test_options.exec_grants().iter().take(exec) {
                if !options
                    .exec_grants()
                    .iter()
                    .any(|approved| approved.request.text() == grant.request.text())
                {
                    refusals.push(grant.refusal());
                }
            }
            for interface in decl.parameters.iter().filter_map(|p| p.foreign_interface()) {
                let refusal = format!(
                    "not granted: Foreign[{interface}]: pass --grant Foreign={interface} to hirsel test"
                );
                // A contained interface needs no command-line approval (FFI-14).
                let approved = options.foreign_grants.contains(interface)
                    || product.contains_foreign_module(interface);
                if (!test_options.foreign_grants.contains(interface) || !approved)
                    && !refusals.contains(&refusal)
                {
                    refusals.push(refusal);
                }
            }
            if !refusals.is_empty() {
                return Err(NativeStop::Entry(refusals.join("\n")));
            }
            for grant in test_options.exec_grants_mut().iter_mut().take(exec) {
                grant.workdir = Some(std::env::current_dir()?);
                grant.seal_policy().map_err(NativeStop::Entry)?;
            }
        }
    }
    test_options.output = options
        .output
        .join(ContentHash::of_bytes(test.to_string().as_bytes()).to_string());
    Ok(test_options)
}
