//! Laws for the native kit boundary, through `run_native_operation`
//! with an independent observer: the provider's call log and the output
//! directory listing.

use crate::native_kit::{
    NativeOutcome, NativeProvider, NativeRun, NativeRunRefusal, run_native_operation,
};
use hirsel_core_layout::Target;
use hirsel_rt_host::native_kit::batch::{BatchRefusal, BatchRequest, ReplyEntry, encode_reply};
use hirsel_rt_host::native_kit::{
    AdmittedEdge, BuildEdge, Engine, Grant, GrantSet, Kit, KitInput, KitPin, KitRefusal, Operation,
    Role, Side, digest, operation_table,
};
use std::collections::BTreeSet;
use std::io;
use std::path::Path;

pub(crate) const HOST: Target = Target::X86_64Linux;
pub(crate) const OUTPUT: Target = Target::Aarch64Linux;
pub(crate) const ALL_OPERATIONS: [Operation; 11] = [
    Operation::Launch,
    Operation::Check,
    Operation::Evaluate,
    Operation::RegistryCheck,
    Operation::Emit(Engine::Cranelift),
    Operation::Emit(Engine::Llvm),
    Operation::Emit(Engine::Wasm),
    Operation::Link,
    Operation::Admit,
    Operation::DirectEmit,
    Operation::DirectLayout,
];

pub(crate) fn input_digest(origin: u8, input: KitInput) -> [u8; 32] {
    let at = KitInput::ALL
        .iter()
        .position(|each| *each == input)
        .unwrap();
    let mut out = [origin; 32];
    out[0] = u8::try_from(at).unwrap();
    out
}

/// A kit approving every grant for every role, holding `inputs`.
pub(crate) fn kit(origin: u8, target: Target, inputs: &[KitInput]) -> Kit {
    let every = GrantSet::of(&Grant::ALL);
    Kit {
        origin: [origin; 32],
        operation_table: operation_table(&ALL_OPERATIONS),
        target,
        approved: Role::ALL
            .iter()
            .map(|role| (*role, every.clone()))
            .collect(),
        inputs: inputs
            .iter()
            .map(|input| (*input, input_digest(origin, *input)))
            .collect(),
    }
}

pub(crate) fn pin(kit: &Kit, role: Role, side: Side) -> KitPin {
    KitPin {
        origin: kit.origin,
        abi: digest(&kit.operation_table),
        inventory: kit.inventory_digest(),
        target: kit.target,
        role,
        grants: role.authority(side),
    }
}

pub(crate) fn edge(role: Role, producer: &Kit, target: &Kit) -> BuildEdge {
    BuildEdge {
        producer: pin(producer, role, Side::Producer),
        target: role
            .uses_target_kit()
            .then(|| pin(target, role, Side::Target)),
    }
}

type Reply = Box<dyn Fn(&BatchRequest) -> Vec<u8>>;

/// Answers every item with `out:<payload>` unless `reply` overrides it.
pub(crate) struct Provider {
    pub(crate) calls: Vec<(BTreeSet<KitInput>, Option<BTreeSet<KitInput>>, BatchRequest)>,
    reply: Option<Reply>,
    /// The raw operation byte of each request, read before any decoding.
    pub(crate) wire_operations: Vec<u8>,
}

impl Provider {
    pub(crate) fn honest() -> Self {
        Self {
            calls: Vec::new(),
            reply: None,
            wire_operations: Vec::new(),
        }
    }

    fn replying(reply: impl Fn(&BatchRequest) -> Vec<u8> + 'static) -> Self {
        Self {
            calls: Vec::new(),
            reply: Some(Box::new(reply)),
            wire_operations: Vec::new(),
        }
    }
}

fn outputs(request: &BatchRequest) -> Vec<Vec<u8>> {
    request
        .items
        .iter()
        .map(|item| [b"out:", item.as_slice()].concat())
        .collect()
}

fn honest_reply(request: &BatchRequest) -> Vec<u8> {
    let outputs = outputs(request);
    let entries: Vec<ReplyEntry<'_>> = outputs
        .iter()
        .enumerate()
        .rev()
        .map(|(index, bytes)| ReplyEntry {
            index: u32::try_from(index).unwrap(),
            kind: ReplyEntry::OUTPUT,
            bytes,
        })
        .collect();
    encode_reply(request, &entries)
}

/// Decodes the request independently of the host's reply decoder: the
/// envelope is fixed-width up to the input digests.
fn parse_request(bytes: &[u8], operation: Operation, target: Target) -> BatchRequest {
    assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), 2);
    assert_eq!(bytes[2], operation.tag());
    let request = u64::from_le_bytes(bytes[3..11].try_into().unwrap());
    let provider_revision: [u8; 32] = bytes[11..43].try_into().unwrap();
    let tag = match target {
        Target::X86_64Linux => 1,
        Target::Aarch64Linux => 2,
        other => panic!("no law target {other:?}"),
    };
    assert_eq!(bytes[43], tag);
    let settings: [u8; 32] = bytes[44..76].try_into().unwrap();
    let sequence = u32::from_le_bytes(bytes[76..80].try_into().unwrap());
    let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
    let inputs = (0..count)
        .map(|at| bytes[84 + 32 * at..116 + 32 * at].try_into().unwrap())
        .collect();
    let limit_at = 84 + 32 * count;
    let output_limit = u64::from_le_bytes(bytes[limit_at..limit_at + 8].try_into().unwrap());
    let mut at = limit_at + 8;
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let mut items = Vec::new();
    for _ in 0..word(at) {
        at += 4;
        let len = word(at);
        items.push(bytes[at + 4..at + 4 + len].to_vec());
        at += len;
    }
    assert_eq!(at + 4, bytes.len());
    BatchRequest {
        operation,
        request,
        provider_revision,
        target,
        settings,
        sequence,
        inputs,
        output_limit,
        items,
    }
}

impl NativeProvider for Provider {
    fn call(&mut self, admitted: &AdmittedEdge, bytes: &[u8]) -> io::Result<Vec<u8>> {
        self.wire_operations.push(bytes[2]);
        let request = parse_request(bytes, admitted.role.operation(), admitted.output_target());
        assert_eq!(request.items, [b"a".to_vec(), b"bc".to_vec()]);
        let reply = self
            .reply
            .as_ref()
            .map_or_else(|| honest_reply(&request), |reply| reply(&request));
        self.calls.push((
            admitted.producer.inputs.keys().copied().collect(),
            admitted
                .target
                .as_ref()
                .map(|kit| kit.inputs.keys().copied().collect()),
            request,
        ));
        Ok(reply)
    }
}

pub(crate) fn run(
    role: Role,
    edge: &BuildEdge,
    producer: &Kit,
    target: Option<&Kit>,
    provider: &mut Provider,
    out: &Path,
) -> Result<NativeOutcome, NativeRunRefusal> {
    run_native_operation(
        NativeRun {
            role,
            host: HOST,
            output: if role.uses_target_kit() { OUTPUT } else { HOST },
            edge,
            producer,
            target,
            request: 41,
            sequence: 7,
            settings: [9; 32],
            output_limit: 64,
            items: vec![b"a".to_vec(), b"bc".to_vec()],
        },
        provider,
        out,
    )
}

pub(crate) fn listing(out: &Path) -> BTreeSet<String> {
    std::fs::read_dir(out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

pub(crate) fn set(inputs: &[KitInput]) -> BTreeSet<KitInput> {
    inputs.iter().copied().collect()
}

pub(crate) fn refused_kit(
    role: Role,
    edge: &BuildEdge,
    producer: &Kit,
    target: Option<&Kit>,
) -> KitRefusal {
    let out = tempfile::tempdir().unwrap();
    let mut provider = Provider::honest();
    let refusal = match run(role, edge, producer, target, &mut provider, out.path()) {
        Err(NativeRunRefusal::Kit(refusal)) => refusal,
        other => panic!("{role:?}: expected a kit refusal, got {other:?}"),
    };
    assert!(
        provider.calls.is_empty(),
        "{role:?}: a refused kit reached the provider"
    );
    assert!(
        listing(out.path()).is_empty(),
        "{role:?}: a refused kit published"
    );
    refusal
}

pub(crate) const EXECUTION: [KitInput; 4] = [
    KitInput::Kernel,
    KitInput::Provider,
    KitInput::Supervisor,
    KitInput::Loader,
];

#[test]
fn native_kit_valid_edges_admit_only_consumed_inputs_and_publish() {
    let cranelift = Role::ModuleGen {
        engine: Engine::Cranelift,
    };
    let link_target = [
        KitInput::Kernel,
        KitInput::Provider,
        KitInput::Supervisor,
        KitInput::LauncherPlatform,
        KitInput::Loader,
        KitInput::RuntimeObjects,
    ];
    // Each kit holds only what its role consumes: no emitter for Check, no
    // other engine for a Cranelift module generator.
    let cases: [(Role, Vec<KitInput>, Option<Vec<KitInput>>); 3] = [
        (Role::Check, EXECUTION.to_vec(), None),
        (
            cranelift,
            [EXECUTION.as_slice(), &[KitInput::Engine(Engine::Cranelift)]].concat(),
            Some(vec![KitInput::Provider]),
        ),
        (
            Role::Link,
            [EXECUTION.as_slice(), &[KitInput::Linker]].concat(),
            Some(link_target.to_vec()),
        ),
    ];
    for (role, producer_inputs, target_inputs) in cases {
        let producer = kit(1, HOST, &producer_inputs);
        let target = kit(2, OUTPUT, target_inputs.as_deref().unwrap_or(&[]));
        let edge = edge(role, &producer, &target);
        let out = tempfile::tempdir().unwrap();
        let mut provider = Provider::honest();
        let target_kit = target_inputs.as_ref().map(|_| &target);
        let outcome = run(
            role,
            &edge,
            &producer,
            target_kit,
            &mut provider,
            out.path(),
        )
        .unwrap();
        assert_eq!(provider.calls.len(), 1, "{role:?}");
        let (producer_seen, target_seen, request) = &provider.calls[0];
        assert_eq!(*producer_seen, set(&producer_inputs), "{role:?}");
        assert_eq!(*target_seen, target_inputs.as_deref().map(set), "{role:?}");
        // The batch is bound to the producer's provider and every consumed
        // input digest, producer first.
        assert_eq!(request.request, 41);
        assert_eq!(request.sequence, 7);
        assert_eq!(request.settings, [9; 32]);
        assert_eq!(request.output_limit, 64);
        assert_eq!(
            request.provider_revision,
            input_digest(1, KitInput::Provider)
        );
        let mut expected: Vec<[u8; 32]> = set(&producer_inputs)
            .iter()
            .map(|i| input_digest(1, *i))
            .collect();
        expected.extend(
            set(target_inputs.as_deref().unwrap_or(&[]))
                .iter()
                .map(|i| input_digest(2, *i)),
        );
        assert_eq!(request.inputs, expected, "{role:?}");
        if role == Role::Check {
            // A check holds no publication grant: results stay in memory.
            assert_eq!(
                outcome,
                NativeOutcome::Results(vec![b"out:a".to_vec(), b"out:bc".to_vec()])
            );
            assert!(listing(out.path()).is_empty());
            continue;
        }
        assert!(matches!(outcome, NativeOutcome::Published(_)), "{role:?}");
        assert_eq!(
            listing(out.path()),
            set_names(&["item-0", "item-1"]),
            "{role:?}"
        );
        assert_eq!(std::fs::read(out.path().join("item-0")).unwrap(), b"out:a");
        assert_eq!(std::fs::read(out.path().join("item-1")).unwrap(), b"out:bc");
    }
}

fn set_names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

pub(crate) fn full(origin: u8, target: Target) -> Kit {
    kit(origin, target, &KitInput::ALL)
}

#[test]
fn native_kit_origin_mismatch_with_matching_abi_refuses_each_side() {
    let (producer, target) = (full(1, HOST), full(2, OUTPUT));
    let edge = edge(Role::Link, &producer, &target);
    let mut stranger = full(3, HOST);
    stranger.operation_table = producer.operation_table.clone();
    assert_eq!(digest(&stranger.operation_table), edge.producer.abi);
    let refusal = refused_kit(Role::Link, &edge, &stranger, Some(&target));
    assert_eq!(
        refusal,
        KitRefusal::Origin {
            side: Side::Producer
        }
    );
    let stranger = full(3, OUTPUT);
    let refusal = refused_kit(Role::Link, &edge, &producer, Some(&stranger));
    assert_eq!(refusal, KitRefusal::Origin { side: Side::Target });
    // Swapping the two pinned kits is caught by the producer's own pin.
    let refusal = refused_kit(Role::Link, &edge, &target, Some(&producer));
    assert_eq!(
        refusal,
        KitRefusal::Origin {
            side: Side::Producer
        }
    );
}

#[test]
fn native_kit_abi_digest_mismatch_refuses_each_side() {
    let (producer, target) = (full(1, HOST), full(2, OUTPUT));
    let edge = edge(Role::Link, &producer, &target);
    let narrowed = operation_table(&[Operation::Link]);
    let mut tampered = producer.clone();
    tampered.operation_table = narrowed.clone();
    let refusal = refused_kit(Role::Link, &edge, &tampered, Some(&target));
    assert_eq!(
        refusal,
        KitRefusal::Abi {
            side: Side::Producer
        }
    );
    let mut tampered = target.clone();
    tampered.operation_table = narrowed;
    let refusal = refused_kit(Role::Link, &edge, &producer, Some(&tampered));
    assert_eq!(refusal, KitRefusal::Abi { side: Side::Target });
}

#[test]
fn native_kit_every_widened_or_unapproved_grant_refuses_on_its_side() {
    let (producer, target) = (full(1, HOST), full(2, OUTPUT));
    for role in Role::ALL {
        let sides: &[Side] = if role.uses_target_kit() {
            &[Side::Producer, Side::Target]
        } else {
            &[Side::Producer]
        };
        for &side in sides {
            let authority = role.authority(side);
            for grant in Grant::ALL
                .into_iter()
                .filter(|grant| !authority.contains(*grant))
            {
                let mut edge = edge(role, &producer, &target);
                let pin = match side {
                    Side::Producer => &mut edge.producer,
                    Side::Target => edge.target.as_mut().unwrap(),
                };
                pin.grants = pin.grants.clone().with(grant);
                let refusal = refused_kit(
                    role,
                    &edge,
                    &producer,
                    role.uses_target_kit().then_some(&target),
                );
                assert_eq!(refusal, KitRefusal::WidenedGrant { side, role, grant });
            }
            // A grant inside the role's authority that the kit's inventory
            // does not approve is refused on that side too.
            let Some(held) = authority.iter().next() else {
                continue;
            };
            let (mut narrow_producer, mut narrow_target) = (producer.clone(), target.clone());
            let narrowed = match side {
                Side::Producer => &mut narrow_producer,
                Side::Target => &mut narrow_target,
            };
            let approved = authority
                .iter()
                .filter(|grant| *grant != held)
                .collect::<Vec<_>>();
            narrowed.approved.insert(role, GrantSet::of(&approved));
            // The pins record the narrowed inventory and still ask for the
            // role's full authority.
            let edge = edge(role, &narrow_producer, &narrow_target);
            let refusal = refused_kit(
                role,
                &edge,
                &narrow_producer,
                role.uses_target_kit().then_some(&narrow_target),
            );
            assert_eq!(
                refusal,
                KitRefusal::UnapprovedGrant {
                    side,
                    role,
                    grant: held
                }
            );
        }
    }
    // Spot the authorities the closed roles must never hold on either side:
    // no emitter for check, guest, registry or admission, and no native
    // engine, linker or child process for either Direct role.
    for role in [
        Role::Check,
        Role::GuestEval,
        Role::RegistryCheck,
        Role::Admission,
        Role::DirectEmit,
        Role::DirectLayout { standalone: false },
        Role::DirectLayout { standalone: true },
    ] {
        for side in [Side::Producer, Side::Target] {
            let authority = role.authority(side);
            assert!(!authority.contains(Grant::Linker), "{role:?}");
            assert!(!authority.contains(Grant::Exec), "{role:?}");
            assert!(
                Engine::ALL
                    .iter()
                    .all(|engine| !authority.contains(Grant::Engine(*engine))),
                "{role:?}"
            );
        }
    }
}

#[test]
fn native_kit_missing_consumed_input_refuses_and_unconsumed_omission_admits() {
    for role in Role::ALL {
        let consumed_producer = role.consumes(Side::Producer);
        let consumed_target = role.consumes(Side::Target);
        let producer = kit(
            1,
            HOST,
            &consumed_producer.iter().copied().collect::<Vec<_>>(),
        );
        let target = kit(
            2,
            OUTPUT,
            &consumed_target.iter().copied().collect::<Vec<_>>(),
        );
        let valid = edge(role, &producer, &target);
        let target_kit = role.uses_target_kit().then_some(&target);
        let out = tempfile::tempdir().unwrap();
        run(
            role,
            &valid,
            &producer,
            target_kit,
            &mut Provider::honest(),
            out.path(),
        )
        .unwrap_or_else(|refusal| panic!("{role:?} with only consumed inputs: {refusal:?}"));
        for (side, consumed) in [
            (Side::Producer, &consumed_producer),
            (Side::Target, &consumed_target),
        ] {
            for &input in consumed {
                let (mut short_producer, mut short_target) = (producer.clone(), target.clone());
                match side {
                    Side::Producer => short_producer.inputs.remove(&input),
                    Side::Target => short_target.inputs.remove(&input),
                };
                let short_edge = edge(role, &short_producer, &short_target);
                let short_target = role.uses_target_kit().then_some(&short_target);
                let refusal = refused_kit(role, &short_edge, &short_producer, short_target);
                assert_eq!(refusal, KitRefusal::MissingInput { side, input });
            }
        }
    }
}

#[test]
fn native_kit_pin_shape_and_target_refusals() {
    let (producer, target) = (full(1, HOST), full(2, OUTPUT));
    // A check records no target pin; pinning one widens it.
    let mut checked = edge(Role::Check, &producer, &target);
    checked.target = Some(pin(&target, Role::Check, Side::Target));
    let refusal = refused_kit(Role::Check, &checked, &producer, Some(&target));
    assert_eq!(
        refusal,
        KitRefusal::TargetPin {
            role: Role::Check,
            pinned: true
        }
    );
    let link = edge(Role::Link, &producer, &target);
    assert_eq!(
        refused_kit(Role::Link, &link, &producer, None),
        KitRefusal::MissingKit { side: Side::Target }
    );
    // A pin for a different role on either side is that side's refusal.
    let mut wrong = link.clone();
    wrong.target.as_mut().unwrap().role = Role::Check;
    assert_eq!(
        refused_kit(Role::Link, &wrong, &producer, Some(&target)),
        KitRefusal::PinRole {
            side: Side::Target,
            pinned: Role::Check
        }
    );
    // A producer kit for another host is refused even with its own pin intact.
    let foreign = full(1, OUTPUT);
    let foreign_edge = edge(Role::Link, &foreign, &target);
    assert_eq!(
        refused_kit(Role::Link, &foreign_edge, &foreign, Some(&target)),
        KitRefusal::Target {
            side: Side::Producer,
            pinned: OUTPUT,
            required: HOST
        }
    );
    // Equal pins share a kit and are still both admitted and recorded.
    let native = full(1, HOST);
    let same = BuildEdge {
        producer: pin(&native, Role::Link, Side::Producer),
        target: Some(pin(&native, Role::Link, Side::Target)),
    };
    let out = tempfile::tempdir().unwrap();
    let mut provider = Provider::honest();
    run_native_operation(
        NativeRun {
            role: Role::Link,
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
    assert_eq!(
        *producer_seen,
        set(&[EXECUTION.as_slice(), &[KitInput::Linker]].concat())
    );
    assert_eq!(
        target_seen.as_ref(),
        Some(&Role::Link.consumes(Side::Target))
    );
}

fn entry(index: u32, kind: u8, bytes: &[u8]) -> ReplyEntry<'_> {
    ReplyEntry { index, kind, bytes }
}

#[test]
fn native_kit_malformed_reply_publishes_nothing() {
    let output = ReplyEntry::OUTPUT;
    type Case = (
        &'static str,
        Box<dyn Fn(&BatchRequest) -> Vec<u8>>,
        BatchRefusal,
    );
    let with = |f: fn(&mut BatchRequest)| {
        move |request: &BatchRequest| {
            let mut other = request.clone();
            f(&mut other);
            encode_reply(&other, &[entry(0, output, b"x"), entry(1, output, b"y")])
        }
    };
    let cases: Vec<Case> = vec![
        (
            "request id",
            Box::new(with(|r| r.request += 1)),
            BatchRefusal::Request(42),
        ),
        (
            "sequence",
            Box::new(with(|r| r.sequence = 0)),
            BatchRefusal::Sequence(0),
        ),
        (
            "provider revision",
            Box::new(with(|r| r.provider_revision[5] ^= 1)),
            BatchRefusal::ProviderRevision,
        ),
        (
            "operation",
            Box::new(with(|r| r.operation = Operation::Admit)),
            BatchRefusal::Operation(Operation::Admit.tag()),
        ),
        (
            "version 1 reply under the v2 ABI",
            Box::new(|r| {
                let mut bytes = honest_reply(r);
                bytes[0] = 1;
                bytes
            }),
            BatchRefusal::Version(1),
        ),
        (
            "too few answers",
            Box::new(|r| encode_reply(r, &[entry(0, ReplyEntry::OUTPUT, b"x")])),
            BatchRefusal::Arity {
                items: 2,
                answered: 1,
            },
        ),
        (
            "index out of range",
            Box::new(|r| {
                encode_reply(
                    r,
                    &[
                        entry(0, ReplyEntry::OUTPUT, b"x"),
                        entry(2, ReplyEntry::OUTPUT, b"y"),
                    ],
                )
            }),
            BatchRefusal::Index { index: 2, items: 2 },
        ),
        (
            "maximum index",
            Box::new(|r| {
                encode_reply(
                    r,
                    &[
                        entry(u32::MAX, ReplyEntry::OUTPUT, b""),
                        entry(0, ReplyEntry::OUTPUT, b""),
                    ],
                )
            }),
            BatchRefusal::Index {
                index: u32::MAX,
                items: 2,
            },
        ),
        (
            "duplicate index",
            Box::new(|r| {
                encode_reply(
                    r,
                    &[
                        entry(1, ReplyEntry::OUTPUT, b"x"),
                        entry(1, ReplyEntry::OUTPUT, b"y"),
                    ],
                )
            }),
            BatchRefusal::Duplicate(1),
        ),
        (
            "unknown kind",
            Box::new(|r| encode_reply(r, &[entry(0, ReplyEntry::OUTPUT, b"x"), entry(1, 7, b"y")])),
            BatchRefusal::Kind { index: 1, kind: 7 },
        ),
        (
            "over the output limit",
            // 64 bytes is the limit; 1 + 64 exceeds it by one.
            Box::new(|r| {
                encode_reply(
                    r,
                    &[
                        entry(0, ReplyEntry::OUTPUT, b"x"),
                        entry(1, ReplyEntry::OUTPUT, &[0; 64]),
                    ],
                )
            }),
            BatchRefusal::OutputLimit { limit: 64 },
        ),
        (
            "declared length past the end",
            Box::new(|r| {
                let mut bytes = honest_reply(r);
                bytes.pop();
                bytes
            }),
            BatchRefusal::Truncated,
        ),
        ("empty", Box::new(|_| Vec::new()), BatchRefusal::Truncated),
        (
            "trailing bytes",
            Box::new(|r| {
                let mut bytes = honest_reply(r);
                bytes.push(0);
                bytes
            }),
            BatchRefusal::TrailingBytes,
        ),
    ];
    let (producer, target) = (full(1, HOST), full(2, OUTPUT));
    let edge = edge(Role::Link, &producer, &target);
    for (name, reply, expected) in cases {
        let out = tempfile::tempdir().unwrap();
        let mut provider = Provider::replying(reply);
        match run(
            Role::Link,
            &edge,
            &producer,
            Some(&target),
            &mut provider,
            out.path(),
        ) {
            Err(NativeRunRefusal::Reply(refusal)) => assert_eq!(refusal, expected, "{name}"),
            other => panic!("{name}: expected a reply refusal, got {other:?}"),
        }
        assert_eq!(provider.calls.len(), 1, "{name}");
        assert!(
            listing(out.path()).is_empty(),
            "{name}: published {:?}",
            listing(out.path())
        );
    }
    // Exactly the limit is admitted, and an engine failure in any item
    // discards the whole group.
    let out = tempfile::tempdir().unwrap();
    let mut provider = Provider::replying(|r| {
        encode_reply(
            r,
            &[
                entry(1, ReplyEntry::OUTPUT, &[0; 63]),
                entry(0, ReplyEntry::OUTPUT, b"x"),
            ],
        )
    });
    run(
        Role::Link,
        &edge,
        &producer,
        Some(&target),
        &mut provider,
        out.path(),
    )
    .unwrap();
    assert_eq!(std::fs::read(out.path().join("item-1")).unwrap().len(), 63);
    let out = tempfile::tempdir().unwrap();
    let mut provider = Provider::replying(|r| {
        encode_reply(
            r,
            &[
                entry(0, ReplyEntry::OUTPUT, b"x"),
                entry(1, ReplyEntry::FAILURE, b"engine"),
            ],
        )
    });
    match run(
        Role::Link,
        &edge,
        &producer,
        Some(&target),
        &mut provider,
        out.path(),
    ) {
        Err(NativeRunRefusal::Engine { index: 1, failure }) => assert_eq!(failure, b"engine"),
        other => panic!("expected an engine failure, got {other:?}"),
    }
    assert!(listing(out.path()).is_empty());
}

#[test]
fn native_kit_inventory_tamper_under_an_intact_pin_refuses_each_side() {
    let (producer, target) = (full(1, HOST), full(2, OUTPUT));
    let edge = edge(Role::Link, &producer, &target);
    let tampers: [(&str, fn(&mut Kit)); 3] = [
        ("provider digest", |kit| {
            kit.inputs.insert(KitInput::Provider, [0xee; 32]);
        }),
        ("runtime objects digest", |kit| {
            kit.inputs.insert(KitInput::RuntimeObjects, [0xee; 32]);
        }),
        ("approved grants", |kit| {
            kit.approved.remove(&Role::Admission);
        }),
    ];
    for (name, tamper) in tampers {
        let mut swapped = producer.clone();
        tamper(&mut swapped);
        assert_eq!(
            refused_kit(Role::Link, &edge, &swapped, Some(&target)),
            KitRefusal::Inventory {
                side: Side::Producer
            },
            "{name}"
        );
        let mut swapped = target.clone();
        tamper(&mut swapped);
        assert_eq!(
            refused_kit(Role::Link, &edge, &producer, Some(&swapped)),
            KitRefusal::Inventory { side: Side::Target },
            "{name}"
        );
    }
}

#[test]
fn native_kit_pin_without_operation_grant_refuses_and_without_publish_writes_nothing() {
    let (producer, target) = (full(1, HOST), full(2, OUTPUT));
    for role in Role::ALL {
        let sides: &[Side] = if role.uses_target_kit() {
            &[Side::Producer, Side::Target]
        } else {
            &[Side::Producer]
        };
        for &side in sides {
            for grant in role.requires(side).iter() {
                let mut edge = edge(role, &producer, &target);
                let pin = match side {
                    Side::Producer => &mut edge.producer,
                    Side::Target => edge.target.as_mut().unwrap(),
                };
                pin.grants = GrantSet::of(
                    &pin.grants
                        .iter()
                        .filter(|g| *g != grant)
                        .collect::<Vec<_>>(),
                );
                let refusal = refused_kit(
                    role,
                    &edge,
                    &producer,
                    role.uses_target_kit().then_some(&target),
                );
                assert_eq!(refusal, KitRefusal::MissingGrant { side, role, grant });
            }
        }
    }
    // A link pinned without the publication grant runs but writes nothing.
    let mut edge = edge(Role::Link, &producer, &target);
    edge.producer.grants = GrantSet::of(&[Grant::ArtifactRead, Grant::Linker]);
    let out = tempfile::tempdir().unwrap();
    let mut provider = Provider::honest();
    let outcome = run(
        Role::Link,
        &edge,
        &producer,
        Some(&target),
        &mut provider,
        out.path(),
    )
    .unwrap();
    assert_eq!(
        outcome,
        NativeOutcome::Results(vec![b"out:a".to_vec(), b"out:bc".to_vec()])
    );
    assert!(listing(out.path()).is_empty());
}
