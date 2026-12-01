//! The serving executor selection rule (docs/spec/launch.md "Serving executor")
//! over hand-written launch plans.
use super::{ServingExecutor, serving_executor};
use hirsel_core_ir::release_recipe::GrantKind;
use hirsel_core_net::{LaunchParameter, LaunchPlan};

fn plan(kinds: &[GrantKind], granted: &[GrantKind]) -> LaunchPlan {
    LaunchPlan {
        parameters: kinds
            .iter()
            .map(|&kind| LaunchParameter {
                kind: kind as u8,
                index: 0,
                name: String::new(),
            })
            .collect(),
        directories: Vec::new(),
        grant_mask: granted.iter().fold(0, |mask, &kind| mask | 1 << kind as u8),
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        secret_grants: Vec::new(),
        cred_grants: Vec::new(),
        loader_pools: Vec::new(),
        root_limit: 0,
        place_allowance: None,
        target: String::new(),
    }
}

/// A Place holding only grants one Execution can be given shares a pack host.
/// Each kind the launcher keeps to one process, bound as a parameter or
/// granted alone, takes the Place out of the pool; so does a Program.
#[test]
fn process_only_grants_select_a_dedicated_process() {
    use GrantKind::*;
    let shared = [Args, Clock, Random, Tasks, Process, Stderr];
    assert_eq!(
        serving_executor(true, &plan(&shared, &shared)),
        ServingExecutor::Packed
    );
    assert_eq!(
        serving_executor(false, &plan(&shared, &shared)),
        ServingExecutor::Dedicated
    );
    for kind in [Exec, Foreign, Secret, Cred, Compiler, Loader, Env, Stdin] {
        let bound: Vec<_> = shared.iter().copied().chain([kind]).collect();
        assert_eq!(
            serving_executor(true, &plan(&bound, &shared)),
            ServingExecutor::Dedicated,
            "{kind:?} parameter"
        );
        assert_eq!(
            serving_executor(true, &plan(&shared, &bound)),
            ServingExecutor::Dedicated,
            "{kind:?} grant"
        );
    }
}
