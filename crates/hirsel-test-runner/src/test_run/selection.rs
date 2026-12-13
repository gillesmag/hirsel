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

/// Intersect captured instances with the checked, name-selected inventory.
/// Preserve the first occurrence of each pair, including unseeded runs.
pub fn recorded_instances(
    tests: &[DefPath],
    rows: &[(String, Option<u64>)],
) -> Vec<(DefPath, Option<u64>)> {
    use std::collections::{BTreeMap, BTreeSet};
    let inventory: BTreeMap<_, _> = tests.iter().map(|test| (test.to_string(), test)).collect();
    let mut seen = BTreeSet::new();
    rows.iter()
        .filter_map(|(name, seed)| {
            let &test = inventory.get(name)?;
            seen.insert((test, *seed)).then(|| (test.clone(), *seed))
        })
        .collect()
}

pub fn select_tests(
    product: &CheckProduct,
    runs: &hirsel_pkg::package_dir::TestRuns,
    owner: Option<&PackageId>,
    filters: &[String],
    exact: &[DefPath],
) -> Result<Vec<DefPath>, String> {
    let own_tests = || {
        product
            .tests()
            .filter(|path| owner.is_none_or(|owner| &path.0.package == owner))
    };
    runs.check_names(&own_tests().collect())?;
    // Each --exact path already resolved to a definition; one that is not
    // this package's test selects nothing, which is a refusal, never a pass.
    if let Some(path) = exact
        .iter()
        .find(|path| !own_tests().any(|test| test == *path))
    {
        return Err(match owner {
            Some(owner) if product.tests().any(|test| test == path) => format!(
                "--exact {:?}: that test belongs to {}@{}, not to the tested package {}@{}",
                path.to_string(),
                path.0.package.name,
                path.0.package.version,
                owner.name,
                owner.version
            ),
            _ => format!(
                "--exact {:?}: that definition exists but is not a test; mark it @test or select a test",
                path.to_string()
            ),
        });
    }
    Ok(own_tests()
        .filter(|path| {
            let path_text = path.to_string();
            (filters.is_empty()
                || filters
                    .iter()
                    .any(|filter| path_text.contains(filter.as_str())))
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
    rebound: Option<&super::ReboundTestDirs>,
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
        if let Some(rebound) = rebound {
            test_options.directories.clone_from(&rebound.directories);
        } else {
            bind_fixtures(
                &decl.parameters,
                &runs.fixtures,
                &mut test_options.directories,
                None,
            )?;
        }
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
                let bound = test_options.foreign_grants.contains(interface);
                // A contained interface needs no command-line approval (FFI-14).
                let approved = options.foreign_grants.contains(interface)
                    || product.contains_foreign_module(interface);
                let reason = match (bound, approved) {
                    (true, true) => continue,
                    (true, false) => format!(
                        "the test configuration binds this external native interface. Pass --grant Foreign={interface} to approve it on this host."
                    ),
                    (false, true) => format!(
                        "missing test binding. Add Foreign({interface:?}) to the test grants or pass --grant Foreign={interface}."
                    ),
                    (false, false) => format!(
                        "this external native interface needs a test binding and explicit host approval. Pass --grant Foreign={interface} to supply both."
                    ),
                };
                let refusal = format!("not granted: Foreign[{interface}]: {reason}");
                if !refusals.contains(&refusal) {
                    refusals.push(refusal);
                }
            }
            if !refusals.is_empty() {
                return Err(NativeStop::Entry(refusals.join("\n")));
            }
            for grant in test_options.exec_grants_mut().iter_mut().take(exec) {
                if grant.base != hirsel_pkg::exec_binding::PolicyBase::Installed {
                    grant.base =
                        hirsel_pkg::exec_binding::PolicyBase::Workdir(std::env::current_dir()?);
                }
                grant.seal_policy().map_err(NativeStop::Entry)?;
            }
        }
    }
    test_options.output = options
        .output
        .join(ContentHash::of_bytes(test.to_string().as_bytes()).to_string());
    Ok(test_options)
}

pub(super) fn bind_fixtures(
    parameters: &[hirsel_core_ir::normal::EntryParameter],
    fixtures: &std::collections::BTreeMap<String, String>,
    directories: &mut Vec<String>,
    rebind: Option<&super::DirRequests>,
) -> Result<(), NativeStop> {
    use hirsel_core_ids::launch::{installed_dir_path, read_only_dir_path};

    if fixtures.is_empty() {
        return Ok(());
    }
    let original = std::mem::take(directories);
    let mut existing = original.into_iter().peekable();
    let mut missing = None;
    for parameter in parameters.iter().filter(|parameter| {
        hirsel_pkg::grant::kind_of_type(&parameter.ty) == hirsel_pkg::grant::kind("Dir")
    }) {
        let configured = existing.peek().and_then(|slot| {
            let name = installed_dir_path(slot).or_else(|| read_only_dir_path(slot))?;
            fixtures.get(name).map(|path| (name, path))
        });
        let named = fixtures.get(&parameter.name);
        if (named.is_some() || configured.is_some())
            && rebind.is_some_and(|rebind| rebind.contains(&parameter.name))
        {
            return Err(NativeStop::Entry(format!(
                "--rebind-dir: parameter {:?} conflicts with --fixture",
                parameter.name
            )));
        }
        let directory = if let Some(path) = named {
            if configured.is_some_and(|(name, _)| name == parameter.name) {
                existing.next();
            }
            Some(path.clone())
        } else if let Some((_, path)) = configured {
            let path = path.clone();
            existing.next();
            Some(path)
        } else {
            existing.next()
        };
        match directory {
            Some(path) if missing.is_none() => directories.push(path),
            Some(_) => {
                return Err(NativeStop::Entry(format!(
                    "not granted: directory parameter {} preceding fixture {}",
                    missing.unwrap_or(""),
                    parameter.name
                )));
            }
            None => {
                missing.get_or_insert(parameter.name.as_str());
            }
        }
    }
    Ok(())
}

pub(super) fn needs_exclusive_run(
    product: &CheckProduct,
    test: &DefPath,
    options: &NativeOptions,
) -> bool {
    let Some(Ok(entry)) = product.test_entry(test) else {
        return false;
    };
    // Every launch is a child process. Keep a test that uses its child's
    // initial thread in the process-only partition even with no grant parameter.
    if product.test_reaches_initial_foreign(test, options) {
        return true;
    }
    let grants = |kind| options.grant_mask & (1 << hirsel_pkg::grant::kind(kind).unwrap()) != 0;
    entry
        .parameters
        .iter()
        .any(|param| match param.ty.as_str() {
            // Unbound grants can open host handles during startup, but only a
            // bound parameter can use one. Drain even unbound runs before
            // starting a test that could change another run's startup inputs.
            // A directory inside the run's own working directory is
            // the run's alone.
            "core@1/core/Dir" => !options
                .directories
                .iter()
                .all(|d| hirsel_pkg::package_dir::private_directory(d)),
            "core@1/core/Net" => grants("Net"),
            "core@1/core/Stdin" => grants("Stdin"),
            "core@1/core/Secret" => !options.secret_grants.is_empty(),
            "core@1/core/Clock"
            | "core@1/core/Random"
            | "core@1/core/Stdout"
            | "core@1/core/Stderr"
            | "core@1/core/Env"
            | "core@1/core/Process"
            | "core@1/core/Tasks" => false,
            _ => true,
        })
}
