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

/// Bug law (O3, PACK-7): `check_serving_pack7` admits every row inside the serving pool's
/// mask (`Pure`, `Metered`, `Task`, `Provider`, including Runner-only `Provider` rows) and
/// refuses every row outside it (`Launch`, `Foreign`, `Exec`) with `NativeStop::Pack7` naming
/// the exact row, symbol and class.
#[test]
fn serving_pack7_refuses_disallowed_import_rows() {
    use hirsel_core_ids::ContentHash;
    use hirsel_core_layout::Target;
    use hirsel_mod::{Backend, Class, Header, Image, Import, Module};

    let module_with = |row: u32| {
        let image = Image {
            header: Header {
                target: Target::X86_64Linux,
                backend: Backend::Cranelift,
                policy: 0,
                abi: hirsel_mod::abi(),
                compiler: ContentHash([0; 32]),
                coreir: ContentHash([0; 32]),
                text_align: 64,
                data_align: 64,
            },
            text: vec![0xc3],
            data: Vec::new(),
            imports: vec![Import::Row(row)],
            text_fixups: Vec::new(),
            data_fixups: Vec::new(),
            entries: Vec::new(),
            spans: Vec::new(),
            cfi: Vec::new(),
            sites: Vec::new(),
            names: Vec::new(),
        };
        image.encode()
    };

    let mut admitted = 0usize;
    let mut refused_launch = 0usize;
    let mut refused_foreign = 0usize;
    let mut refused_exec = 0usize;
    for (idx, &(symbol, class)) in hirsel_mod::ROWS.iter().enumerate() {
        let expected_row = u32::try_from(idx).unwrap();
        let bytes = module_with(expected_row);
        let module = Module::parse(&bytes).unwrap();
        let expected_class = match class {
            Class::Pure | Class::Metered | Class::Task | Class::Provider => None,
            Class::Launch => {
                refused_launch += 1;
                Some("launch")
            }
            Class::Foreign => {
                refused_foreign += 1;
                Some("foreign")
            }
            Class::Exec => {
                refused_exec += 1;
                Some("exec")
            }
        };
        match expected_class {
            None => {
                admitted += 1;
                assert!(
                    crate::native::placement::check_serving_pack7(&module).is_ok(),
                    "serving row {expected_row} ({symbol}) was unexpectedly refused"
                );
            }
            Some(expected_class) => {
                let err = crate::native::placement::check_serving_pack7(&module).expect_err(
                    &format!("non-serving row {expected_row} ({symbol}) was not refused"),
                );
                assert!(
                    matches!(
                        err,
                        crate::NativeStop::Pack7 {
                            row,
                            symbol: got_symbol,
                            class,
                        } if row == expected_row && got_symbol == symbol && class == expected_class
                    ),
                    "wrong PACK-7 error for row {expected_row} ({symbol}): {err:?}"
                );
            }
        }
    }
    assert!(
        admitted > 0 && refused_launch > 0 && refused_foreign > 0 && refused_exec > 0,
        "incomplete PACK-7 row coverage: admitted={admitted} launch={refused_launch} foreign={refused_foreign} exec={refused_exec}"
    );
}
