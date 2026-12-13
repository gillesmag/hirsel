//! Laws for the Direct roles of the v2 native kit operation ABI, through
//! `run_native_operation` with the provider's raw request bytes, call log and
//! the output directory listing as independent observers.

use crate::native_kit::{NativeOutcome, NativeRun, run_native_operation};
use crate::native_kit_laws::{
    ALL_OPERATIONS, EXECUTION, HOST, OUTPUT, Provider, edge, full, input_digest, kit, listing, pin,
    refused_kit, run, set,
};
use hirsel_rt_host::native_kit::{
    BuildEdge, Engine, Grant, GrantSet, KitInput, KitRefusal, Operation, Role, Side, admit_edge,
    digest, operation_table,
};
use std::collections::BTreeSet;

const EMIT: Role = Role::DirectEmit;
const PACKED: Role = Role::DirectLayout { standalone: false };
const STANDALONE: Role = Role::DirectLayout { standalone: true };

/// Target inputs for Direct roles: bindings for emission and packed layout, bindings and
/// the shell for a standalone layout.
fn direct_target_inputs(role: Role) -> Vec<KitInput> {
    if role == STANDALONE {
        vec![KitInput::Provider, KitInput::TargetShell]
    } else {
        vec![KitInput::Provider]
    }
}

#[test]
fn native_kit_direct_roles_run_as_operations_10_and_11_without_engine_or_linker() {
    // Wire tags from the inventory encoding, not from the code.
    for (role, wire) in [(EMIT, 10u8), (PACKED, 11), (STANDALONE, 11)] {
        // The kits hold no engine, linker, launcher platform or runtime
        // objects: Direct consumes none of them.
        let producer = kit(1, HOST, &EXECUTION);
        let target_inputs = direct_target_inputs(role);
        let target = kit(2, OUTPUT, &target_inputs);
        let edge = edge(role, &producer, &target);
        for pin in [&edge.producer, edge.target.as_ref().unwrap()] {
            assert!(!pin.grants.contains(Grant::Linker), "{role:?}");
            assert!(
                Engine::ALL
                    .iter()
                    .all(|engine| !pin.grants.contains(Grant::Engine(*engine))),
                "{role:?}"
            );
        }
        let out = tempfile::tempdir().unwrap();
        let mut provider = Provider::honest();
        let outcome = run(
            role,
            &edge,
            &producer,
            Some(&target),
            &mut provider,
            out.path(),
        )
        .unwrap_or_else(|refusal| panic!("{role:?}: {refusal:?}"));
        assert_eq!(provider.wire_operations, [wire], "{role:?}");
        let (producer_seen, target_seen, request) = &provider.calls[0];
        assert_eq!(*producer_seen, set(&EXECUTION), "{role:?}");
        assert_eq!(*target_seen, Some(set(&target_inputs)), "{role:?}");
        let mut expected: Vec<[u8; 32]> = set(&EXECUTION)
            .iter()
            .map(|input| input_digest(1, *input))
            .collect();
        expected.extend(set(&target_inputs).iter().map(|i| input_digest(2, *i)));
        assert_eq!(request.inputs, expected, "{role:?}");
        assert!(matches!(outcome, NativeOutcome::Published(_)), "{role:?}");
        assert_eq!(
            listing(out.path()),
            BTreeSet::from(["item-0", "item-1"].map(String::from)),
            "{role:?}"
        );
    }
    // Equal pins on a native build are both admitted and both recorded.
    let native = kit(
        1,
        HOST,
        &[EXECUTION.as_slice(), &[KitInput::TargetShell]].concat(),
    );
    let same = BuildEdge {
        producer: pin(&native, STANDALONE, Side::Producer),
        target: Some(pin(&native, STANDALONE, Side::Target)),
    };
    let out = tempfile::tempdir().unwrap();
    let mut provider = Provider::honest();
    run_native_operation(
        NativeRun {
            role: STANDALONE,
            host: HOST,
            output: HOST,
            edge: &same,
            producer: &native,
            target: Some(&native),
            request: 41,
            sequence: 7,
            settings: [9; 32],
            output_limit: 64,
            items: vec![b"a".to_vec(), b"bc".to_vec()],
        },
        &mut provider,
        out.path(),
    )
    .unwrap();
    let (producer_seen, target_seen, _) = &provider.calls[0];
    assert_eq!(*producer_seen, set(&EXECUTION));
    assert_eq!(
        *target_seen,
        Some(set(&[KitInput::Provider, KitInput::TargetShell]))
    );
    // A coincident pin widened on the target side alone is refused on that
    // side, before work: each side is still checked against its own pin.
    let mut widened = same.clone();
    let target_pin = widened.target.as_mut().unwrap();
    target_pin.grants = target_pin.grants.clone().with(Grant::Linker);
    assert_eq!(
        admit_edge(STANDALONE, HOST, HOST, &widened, &native, Some(&native)),
        Err(KitRefusal::WidenedGrant {
            side: Side::Target,
            role: STANDALONE,
            grant: Grant::Linker
        })
    );
}

#[test]
fn native_kit_direct_authority_refusals_follow_dn6() {
    let (producer, target) = (full(1, HOST), full(2, OUTPUT));
    let mut widened = Vec::new();
    for role in [EMIT, PACKED, STANDALONE] {
        for grant in Engine::ALL
            .map(Grant::Engine)
            .into_iter()
            .chain([Grant::Linker])
        {
            widened.push((role, Side::Producer, grant));
            widened.push((role, Side::Target, grant));
        }
    }
    // Executable output only for a standalone layout.
    widened.push((PACKED, Side::Target, Grant::ExecutableOutput));
    widened.push((EMIT, Side::Target, Grant::ExecutableOutput));
    for (role, side, grant) in widened {
        let mut edge = edge(role, &producer, &target);
        let pin = match side {
            Side::Producer => &mut edge.producer,
            Side::Target => edge.target.as_mut().unwrap(),
        };
        pin.grants = pin.grants.clone().with(grant);
        assert_eq!(
            refused_kit(role, &edge, &producer, Some(&target)),
            KitRefusal::WidenedGrant { side, role, grant },
            "{role:?} {side:?} {grant:?}"
        );
    }
    // A standalone layout needs executable output and the target shell.
    let mut unexecutable = edge(STANDALONE, &producer, &target);
    let held = unexecutable.target.as_ref().unwrap().grants.clone();
    unexecutable.target.as_mut().unwrap().grants = GrantSet::of(
        &held
            .iter()
            .filter(|grant| *grant != Grant::ExecutableOutput)
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        refused_kit(STANDALONE, &unexecutable, &producer, Some(&target)),
        KitRefusal::MissingGrant {
            side: Side::Target,
            role: STANDALONE,
            grant: Grant::ExecutableOutput
        }
    );
    let shellless = kit(2, OUTPUT, &[KitInput::Provider]);
    let shellless_edge = edge(STANDALONE, &producer, &shellless);
    assert_eq!(
        refused_kit(STANDALONE, &shellless_edge, &producer, Some(&shellless)),
        KitRefusal::MissingInput {
            side: Side::Target,
            input: KitInput::TargetShell
        }
    );
}

#[test]
fn native_kit_direct_replay_under_another_role_or_kit_refuses_before_work() {
    let (producer, target) = (full(1, HOST), full(2, OUTPUT));
    let cranelift = Role::ModuleGen {
        engine: Engine::Cranelift,
    };
    // An edge pinned for one role replayed as another.
    let replays = [
        (EMIT, PACKED),
        (PACKED, STANDALONE),
        (STANDALONE, PACKED),
        (cranelift, EMIT),
        (EMIT, cranelift),
        (Role::Link, STANDALONE),
    ];
    for (pinned, replayed) in replays {
        let edge = edge(pinned, &producer, &target);
        assert_eq!(
            refused_kit(replayed, &edge, &producer, Some(&target)),
            KitRefusal::PinRole {
                side: Side::Producer,
                pinned
            },
            "{pinned:?} as {replayed:?}"
        );
    }
    // The same role replayed under another kit with an identical table.
    let emit_edge = edge(EMIT, &producer, &target);
    let mut stranger = full(3, HOST);
    stranger.operation_table = producer.operation_table.clone();
    assert_eq!(
        refused_kit(EMIT, &emit_edge, &stranger, Some(&target)),
        KitRefusal::Origin {
            side: Side::Producer
        }
    );
    // A kit whose table lacks the Direct operations, under its own pin.
    let native_only: Vec<Operation> = ALL_OPERATIONS
        .into_iter()
        .filter(|op| !matches!(op, Operation::DirectEmit | Operation::DirectLayout))
        .collect();
    let mut old = full(1, HOST);
    old.operation_table = operation_table(&native_only);
    let old_edge = edge(PACKED, &old, &target);
    assert_eq!(
        refused_kit(PACKED, &old_edge, &old, Some(&target)),
        KitRefusal::MissingOperation {
            side: Side::Producer,
            operation: Operation::DirectLayout
        }
    );
    // A v1 operation table is refused whole, under its own pin.
    let mut v1 = full(1, HOST);
    let tags: BTreeSet<u8> = (1..=9).collect();
    v1.operation_table = [&[1, 0, 9][..], &tags.into_iter().collect::<Vec<_>>()].concat();
    let v1_edge = edge(EMIT, &v1, &target);
    assert_eq!(digest(&v1.operation_table), v1_edge.producer.abi);
    assert_eq!(
        refused_kit(EMIT, &v1_edge, &v1, Some(&target)),
        KitRefusal::MalformedTable {
            side: Side::Producer
        }
    );
}
