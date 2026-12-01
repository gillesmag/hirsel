//! Which tests a request selects, and each run of them.
use hirsel_core_driver::CheckProduct;
use hirsel_core_ids::{DefPath, PackageId};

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
