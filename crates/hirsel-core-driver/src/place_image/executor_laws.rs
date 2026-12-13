//! The serving executor selection rule (docs/spec/launch.md "Serving executor")
//! over hand-written launch plans.
use super::{ServingExecutor, serving_executor};
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_net::{LaunchBinding, LaunchParameter, LaunchPlan, MaskedGrant};

fn binding(kind: GrantKind, granted: bool) -> LaunchBinding {
    match kind {
        GrantKind::Dir => LaunchBinding::Dir(granted.then(|| ".".to_owned())),
        GrantKind::Secret => {
            LaunchBinding::Secret(granted.then(|| {
                hirsel_core_net::SecretGrant::new("key", "sealed:app", "tls_serve").unwrap()
            }))
        }
        GrantKind::Cred => LaunchBinding::Cred(
            granted.then(|| hirsel_core_net::CredGrant::new("aws", "sealed:app", "kdf").unwrap()),
        ),
        GrantKind::Loader => LaunchBinding::Loader(granted.then(|| "pool".to_owned())),
        GrantKind::Args => LaunchBinding::Args,
        GrantKind::Foreign => LaunchBinding::Foreign,
        GrantKind::Exec => LaunchBinding::Exec,
        GrantKind::Places => LaunchBinding::Places,
        GrantKind::Hub => LaunchBinding::Hub(granted.then(|| "complete".into())),
        GrantKind::ChildCall => {
            LaunchBinding::ChildCall(granted.then(|| ("runs".into(), "cancel".into())))
        }
        GrantKind::Seed => LaunchBinding::Seed,
        GrantKind::TelemetrySource => LaunchBinding::TelemetrySource,
        GrantKind::Cores => LaunchBinding::Cores(granted.then_some(0)),
        other => LaunchBinding::Masked {
            kind: MaskedGrant::from_kind(other).expect("remaining kinds are masked"),
            granted,
        },
    }
}

fn plan(kinds: &[GrantKind], granted: &[GrantKind]) -> LaunchPlan {
    LaunchPlan {
        parameters: kinds
            .iter()
            .map(|&kind| LaunchParameter {
                index: 0,
                name: String::new(),
                binding: binding(kind, granted.contains(&kind)),
            })
            .collect(),
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 0,
        place_allowance: None,
        accepts_place_links: false,
        target: crate::host::HOST_TARGET.triple().to_owned(),
    }
}

/// A Place holding only grants one Execution can be given shares a pack host.
/// Each kind the launcher keeps to one process, bound or unbound, takes the
/// Place out of the pool; so does a Program.
#[test]
fn process_only_grants_select_a_dedicated_process() {
    use GrantKind::*;
    let shared = [
        Dir,
        Net,
        Clock,
        Random,
        Stdout,
        Stderr,
        Process,
        Tasks,
        Args,
        Secret,
        Cred,
        Places,
        Seed,
        Telemetry,
        TelemetrySource,
        Hub,
        ChildCall,
        Cores,
    ];
    assert_eq!(
        serving_executor(true, &plan(&shared, &shared)),
        ServingExecutor::Packed
    );
    assert_eq!(
        serving_executor(false, &plan(&shared, &shared)),
        ServingExecutor::Dedicated("Program")
    );
    let dedicated = [Exec, Foreign, Compiler, Loader, Env, Stdin, Handover];
    for tag in 0..hirsel_core_ids::launch::GRANT_NAMES.len() {
        let kind = GrantKind::from_tag(tag as u8).unwrap();
        assert_ne!(
            shared.contains(&kind),
            dedicated.contains(&kind),
            "{kind:?}"
        );
        if shared.contains(&kind) {
            assert_eq!(
                serving_executor(true, &plan(&[kind], &[])),
                ServingExecutor::Packed,
                "{kind:?} unbound"
            );
        }
    }
    for kind in dedicated {
        let bound: Vec<_> = shared.iter().copied().chain([kind]).collect();
        assert_eq!(
            serving_executor(true, &plan(&bound, &shared)),
            ServingExecutor::Dedicated(hirsel_core_ids::launch::GRANT_NAMES[kind as usize]),
            "{kind:?} unbound parameter"
        );
        assert_eq!(
            serving_executor(true, &plan(&bound, &bound)),
            ServingExecutor::Dedicated(hirsel_core_ids::launch::GRANT_NAMES[kind as usize]),
            "{kind:?} granted parameter"
        );
    }
    for granted in [false, true] {
        let launch = plan(&[Handover], if granted { &[Handover] } else { &[] });
        let services = crate::native_entry::launch_config::services(&launch);
        assert_eq!(services.handover.is_some(), granted);
    }
    let mut cores = plan(&[Cores], &[Cores]);
    assert_eq!(serving_executor(true, &cores), ServingExecutor::Packed);
    cores.parameters[0].binding = LaunchBinding::Cores(Some(1));
    assert_eq!(
        serving_executor(true, &cores),
        ServingExecutor::Dedicated("Cores")
    );
    let mut network = plan(&[Net], &[Net]);
    for (rule, reason) in [
        ("UnixConnect peer service.sock", "UnixConnect"),
        ("UnixSend peer service.sock", "UnixSend"),
        ("UdpSend 127.0.0.0/8 0-65535", "UdpSend"),
        ("UnixListen peer service.sock", "UnixListen"),
        ("UnixBind peer service.sock", "UnixBind"),
        ("UdpBind 127.0.0.0/8 0-65535", "UdpBind"),
    ] {
        network.net_rules = vec![hirsel_core_net::GrantRule::parse(rule).unwrap()];
        assert_eq!(
            serving_executor(true, &network),
            ServingExecutor::Dedicated(reason)
        );
    }
    for rule in [
        "Resolve *",
        "Connect 127.0.0.0/8 443-443",
        "Listen 127.0.0.0/8 0-65535",
    ] {
        network.net_rules = vec![hirsel_core_net::GrantRule::parse(rule).unwrap()];
        assert_eq!(serving_executor(true, &network), ServingExecutor::Packed);
    }
    network.net_rules.clear();
    network.target = "unsupported".into();
    assert_eq!(
        serving_executor(true, &network),
        ServingExecutor::Dedicated("target without module support")
    );
}

/// Bug law (O3, PACK-7): `check_serving_pack7` admits every row inside the serving pool's
/// mask (`Pure`, `Metered`, `Task`, `Provider`, including Runner-only `Provider` rows) and
/// refuses every row outside it (`Launch`, `Foreign`, `Exec`) with `NativeStop::Pack7` naming
/// the exact row, symbol and class.
#[test]
fn serving_pack7_refuses_disallowed_import_rows() {
    use hirsel_core_ids::ContentHash;
    use hirsel_core_layout::Target;
    use hirsel_mod::{Backend, Class, Header, Image, Module};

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
                density: hirsel_mod::Density::Packed,
            },
            text: vec![0xc3],
            data: Vec::new(),
            imports: vec![row],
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

/// Regression law (6478): the superseded 1-fn-at-a-time LLVM packed-module loop
/// is deleted; both `Members::units` and optimised `OutputKind::Module`
/// `emit_bound` refuse `Backend::Llvm` explicitly.
#[test]
fn llvm_packed_module_refuses_single_unit_loop() {
    use crate::native::{Backend, Link, NativeOptions};
    use crate::store::Store;
    use hirsel_core_ids::{ContentHash, DefPath};
    use hirsel_core_ir::extent::ViewContracts;
    use hirsel_core_ir::{Identity, Module};
    use hirsel_core_layout::OutputKind;

    let dir = tempfile::tempdir().unwrap();
    let mut options = NativeOptions::development(
        hirsel_core_ids::CompilerIdentity::new(ContentHash([0; 32])),
        crate::host::HOST_TARGET.triple().to_owned(),
        std::path::PathBuf::new(),
        Link::Driver(std::path::PathBuf::new()),
        dir.path().join("place.mod"),
        dir.path().join("cas"),
    );
    options.backend = Backend::Llvm;
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    options.output_kind = OutputKind::Module;

    let store = Store::cas(&options.cas).unwrap();
    let mut members = super::super::place_members::Members::default();
    let err = members
        .units(
            None,
            ContentHash([0; 32]),
            (&store, None),
            (Default::default(), &[], Default::default()),
            &options,
            &std::sync::Arc::new(ViewContracts::default()),
        )
        .err()
        .expect("Members::units must refuse Backend::Llvm");
    assert!(
        matches!(err, crate::NativeStop::Entry(ref msg) if msg.contains("partitioned release")),
        "unexpected Members::units refusal: {err:?}"
    );

    let module = Module::default();
    let identity = Identity::plain(DefPath::from_full("app@1/main/entry").unwrap());
    let mut glue = crate::native::glue::Transient::default();
    let err = crate::native::emit_bound(
        std::borrow::Cow::Borrowed(&module),
        (Vec::new(), &Default::default()),
        &options,
        ContentHash([0; 32]),
        &identity,
        &mut glue,
        None,
    )
    .expect_err("emit_bound must refuse optimised LLVM OutputKind::Module");
    assert!(
        err.contains("partitioned release"),
        "unexpected emit_bound refusal: {err}"
    );
}
