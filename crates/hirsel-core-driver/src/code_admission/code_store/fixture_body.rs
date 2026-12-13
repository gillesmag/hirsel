use super::*;
pub(super) fn replay_declaration() -> normal::ExportDeclaration {
    normal::ExportDeclaration {
        public: true,
        waits: false,
        parameters: 0,
        capability_kinds: 0,
        adapter: ContentHash([7; 32]),
    }
}

#[test]
fn startup_getters_require_toolchain_runner() {
    let harness = Harness::new(LARGE);
    for (op, parameters, inputs) in [
        ("front_session", "", ""),
        ("lifecycle_session", "", ""),
        ("startup_scratch", "", ""),
        ("ingress_right", "u64, u64", "v0, v0"),
        ("seat_right", "u64, u64", "v0, v0"),
    ] {
        let mut fixture = Fixture::new("entry");
        let entry = fixture.body(
            "entry",
            "()",
            &format!("sig g1 = ({parameters}) -> (u64)"),
            &format!("v0: u64 = const 0\nv1: u64 = call rt.{op} g1 ({inputs})\nreturn"),
        );
        fixture.recipe.exports[0].address = fixture.group(&[(entry, vec![])], 0);
        fixture.recipe.toolchain.push(crate::package("runner"));
        assert!(
            matches!(
                failure(harness.admit(&fixture)),
                AdmissionError::Binding("startup getter requires the toolchain Runner")
            ),
            "{op}"
        );
    }
    use hirsel_core_ids::binding::{BindingOperation, RegistrationKind};
    let operations = RegistrationKind::ALL
        .iter()
        .flat_map(|kind| kind.operations().iter().copied());
    for operation in std::iter::once(None).chain(operations.map(Some)) {
        let name = operation.map_or("installed_bindings", |op| {
            op.symbol().name().strip_prefix("hirsel_core_").unwrap()
        });
        let mut signature = vec!["&mut t0"];
        let mut arguments = vec!["&a0"];
        let mut types = vec!["t0"];
        let mut slots = 1;
        if operation.is_none() {
            signature.push("u64");
            arguments.push("v0");
        }
        if let Some(op) = operation {
            signature.extend(["u64", "u64"]);
            arguments.extend(["v0", "v0"]);
            let write = !matches!(
                op,
                BindingOperation::Compute | BindingOperation::Granted | BindingOperation::Query
            );
            if op == BindingOperation::Query {
                signature.push("&view t0");
                arguments.push("&a1");
                types.push("t0");
                slots += 1;
            }
            if write {
                signature.extend(["&mut t0", "&view t0"]);
                arguments.extend(["&a1", "&a2"]);
                types.extend(["t0", "t0"]);
                slots += 2;
            }
            signature.push(if op == BindingOperation::Granted {
                "&take t0"
            } else {
                "&view t0"
            });
            arguments.push(if write {
                "&a3"
            } else if op == BindingOperation::Query {
                "&a2"
            } else {
                "&a1"
            });
            types.push("t0");
            slots += 1;
        }
        let mut source = format!(
            "core v1\ntype t0 = own \"app@1/main/Operand\" {{ word: u64 }}\nsig g0 = () -> ()\nsig g1 = ({}) -> ()\ninst n0 = app@1/main/entry [] []\nfn f0 = n0 g0 {{\n",
            signature.join(", "),
        );
        for i in 0..slots {
            source.push_str(&format!("  slot s{i} = t0\n  addr a{i} = s{i} : t0\n"));
        }
        for i in 1..slots {
            source.push_str(&format!("  addr a{} = s{i} field 0 : u64\n", slots + i - 1));
        }
        source.push_str("b0:\n  v0: u64 = const 0\n");
        for i in 0..slots {
            source.push_str(&format!("  live s{i}\n  address a{i}\n"));
        }
        for i in 1..slots {
            let field = slots + i - 1;
            source.push_str(&format!("  address a{field}\n  store a{field}, v0\n"));
        }
        source.push_str(&format!(
            "  call rt.{name}[{}] g1 ({})\n  return\n}}",
            types.join(", "),
            arguments.join(", ")
        ));
        let mut fixture = Fixture::new("entry");
        let module = hirsel_core_ir::text::parse(&source).unwrap();
        let body = fixture.module_body("entry", module, vec![]);
        fixture.recipe.exports[0].address = fixture.group(&[(body, vec![])], 0);
        fixture.recipe.toolchain.push(crate::package("runner"));
        let expected = if operation.is_some() {
            "installed binding call requires the toolchain Runner"
        } else {
            "startup getter requires the toolchain Runner"
        };
        let refused = failure(harness.admit(&fixture));
        assert!(
            matches!(refused, AdmissionError::Binding(reason) if reason == expected),
            "{name}: {refused:?}"
        );
    }
}

#[test]
fn replay_export_roles() {
    use hirsel_core_ir::release_recipe::Role::{Publish, Replay};
    let harness = Harness::new(LARGE);
    let factory = |role, declaration, grants| {
        let mut fixture = Fixture::leaf();
        fixture.add_factory(role, declaration, grants);
        fixture
    };
    let mut good = factory(Replay, replay_declaration(), false);
    let admitted = harness
        .admit(&good)
        .expect("the role accepts a public grant-free factory");
    let walks = &admitted.release().export_groups;
    assert_eq!(walks.iter().map(Vec::len).collect::<Vec<_>>(), vec![1, 1]);
    drop(admitted);
    for (role, declaration, grants, expected) in [
        (
            Replay,
            normal::ExportDeclaration {
                parameters: 1,
                ..replay_declaration()
            },
            false,
            "member does not fit its export role",
        ),
        (
            Replay,
            normal::ExportDeclaration {
                waits: true,
                ..replay_declaration()
            },
            false,
            "export requires a public non-waiting declaration",
        ),
        (
            Replay,
            normal::ExportDeclaration {
                public: false,
                ..replay_declaration()
            },
            false,
            "export requires a public non-waiting declaration",
        ),
        (
            Publish,
            normal::ExportDeclaration {
                capability_kinds: 1,
                ..replay_declaration()
            },
            false,
            "member does not fit its export role",
        ),
        (
            Publish,
            replay_declaration(),
            true,
            "member does not fit its export role",
        ),
    ] {
        assert!(matches!(harness.admit(&factory(role, declaration, grants)),
                Err(AdmissionError::Binding(reason)) if reason == expected));
    }
    good.recipe.exports[1].role = Replay;
    assert!(matches!(
        harness.admit(&good),
        Err(AdmissionError::Conflict(_))
    ));
    good.recipe.exports[1].name = "factory".into();
    assert!(matches!(
        harness.admit(&good),
        Err(AdmissionError::Conflict(_))
    ));
}

pub(super) fn assert_admission_refusals(harness: &Harness) {
    assert_retired_frames(harness);
    let store = CodeStore::new(harness.root());
    let fixture = Fixture::leaf();
    let body = fixture.recipe.bodies[0];
    for (kind, object) in [
        (ObjectKind::Body, body.body),
        (ObjectKind::Annex, body.annex),
        (ObjectKind::Group, fixture.recipe.groups[0]),
    ] {
        fixture.publish_object(&store, kind, object);
    }
    assert!(harness.admit(&fixture).is_ok());

    let mut fixture = fixture;
    fixture.recipe.bodies.clear();
    let recipe = store
        .put(ObjectKind::Recipe, &fixture.recipe.encode())
        .unwrap();
    assert!(matches!(
        admit_local(COMPILER, &store, recipe.hash, &limits(), &NativeSemantics),
        Err(AdmissionError::Missing(hash)) if hash == body.body.hash
    ));
    assert!(matches!(
        failure(harness.admit(&fixture)),
        AdmissionError::Missing(hash) if hash == body.body.hash
    ));

    fixture.recipe.bodies.push(body);
    let value = fixture.object(
        ObjectKind::Value,
        hirsel_core_ir::static_data::encode_value_object(
            ContentHash([7; 32]),
            &hirsel_core_ir::StaticValue::Bits(7),
        ),
    );
    fixture.recipe.values.push(value);
    fixture.publish_object(&store, ObjectKind::Value, value);
    let recipe = store
        .put(ObjectKind::Recipe, &fixture.recipe.encode())
        .unwrap();
    assert!(matches!(
        admit_local(COMPILER, &store, recipe.hash, &limits(), &NativeSemantics),
        Err(AdmissionError::Extra(hash)) if hash == value.hash
    ));
    assert!(matches!(
        failure(harness.admit(&fixture)),
        AdmissionError::Extra(hash) if hash == value.hash
    ));
}

fn assert_retired_frames(harness: &Harness) {
    let mut fixture = Fixture::new("entry");
    let callee = fixture.body("old", "()", "", "return");
    let mut old = fixture
        .objects
        .remove(&ObjectKey {
            kind: ObjectKind::Body,
            hash: callee.body.hash,
        })
        .unwrap();
    old[..10].copy_from_slice(b"HIRBODY\0\x03\0");
    fixture.recipe.bodies.clear();
    let old = BodyRef::loose(fixture.object(ObjectKind::Body, old), callee.annex);
    fixture.recipe.bodies.push(old);
    let callee = fixture.group(&[(old, vec![])], 0);
    let entry = fixture.body("entry", "()", &uses("old"), "call f1 g0 ()\nreturn");
    fixture.recipe.exports[0].address =
        fixture.group(&[(entry, vec![Binding::External(callee)])], 0);
    assert!(matches!(
        failure(harness.admit(&fixture)),
        AdmissionError::Unsupported("code frame version")
    ));

    // An annex of version 8, whose sites held their file's digest: the
    // recipe's source rows hold it now, so the old annex is refused.
    let mut annexed = Fixture::new("entry");
    let entry = annexed.body("entry", "()", "", "return");
    let mut old = annexed
        .objects
        .remove(&ObjectKey {
            kind: ObjectKind::Annex,
            hash: entry.annex.hash,
        })
        .unwrap();
    old[..11].copy_from_slice(b"HIRANNEX\0\x08\0");
    annexed.recipe.bodies.clear();
    let entry = BodyRef::loose(entry.body, annexed.object(ObjectKind::Annex, old));
    annexed.recipe.bodies.push(entry);
    annexed.recipe.exports[0].address = annexed.group(&[(entry, vec![])], 0);
    assert!(matches!(
        failure(harness.admit(&annexed)),
        AdmissionError::Unsupported("code frame version")
    ));

    let mut prior = fixture.recipe.encode();
    prior[11..13].copy_from_slice(&2u16.to_le_bytes());
    let error = failure(harness.run(limits(), &NativeSemantics, |peer| {
        request(peer, Recipe::hash(&prior), &prior);
        assert!(read_need(peer).is_none());
    }));
    assert!(matches!(error, AdmissionError::Unsupported(reason) if reason.contains("Republish")));
    let store = CodeStore::new(harness.root());
    let stored = store.put(ObjectKind::Recipe, &prior).unwrap();
    let restore =
        crate::code_admission::read_stored_recipe(&store, stored.hash, &limits()).unwrap_err();
    assert!(matches!(
        restore.get_ref().and_then(|error| error.downcast_ref::<hirsel_core_ir::decode::DecodeError>()),
        Some(hirsel_core_ir::decode::DecodeError::Unsupported(reason)) if reason.contains("Republish")
    ));
    for (version, domain) in [
        (4, "hirsel.release-recipe.v4"),
        (5, "hirsel.release-recipe.v5"),
        (6, "hirsel.release-recipe.v6"),
        (7, "hirsel.release-recipe.v7"),
        (8, "hirsel.release-recipe.v8"),
        (9, "hirsel.release-recipe.v9"),
        (10, "hirsel.release-recipe.v10"),
        (11, "hirsel.release-recipe.v11"),
    ] {
        let retired = [b"HIRRECIP\0".as_slice(), &[version, 0, 5, 0]].concat();
        let root = ContentHash::of_parts(domain, [&retired[..]]);
        let refusal = failure(harness.run(limits(), &NativeSemantics, |peer| {
            request(peer, root, &retired);
            assert!(
                read_need(peer).is_none(),
                "obsolete versions must not request objects"
            );
        }));
        assert!(matches!(
            refusal,
            AdmissionError::Unsupported("code frame version")
        ));
    }
}

// V-09: a recipe read back from a code store is refused by the caller's recipe byte
// limit and decoded under its decode budget, never with an unlimited payer.
#[test]
fn stored_recipe_reads_within_the_admission_limits() {
    let harness = Harness::new(LARGE);
    let fixture = Fixture::leaf();
    let bytes = fixture.recipe.encode();
    let store = CodeStore::new(harness.root());
    let root = store.put(ObjectKind::Recipe, &bytes).unwrap().hash;
    let refusal = |limits: &AdmissionLimits| {
        let error = crate::code_admission::read_stored_recipe(&store, root, limits).unwrap_err();
        (error.kind(), error.to_string())
    };
    let short = AdmissionLimits {
        recipe_bytes: bytes.len() - 1,
        ..limits()
    };
    let (kind, why) = refusal(&short);
    assert_eq!(kind, std::io::ErrorKind::OutOfMemory);
    assert!(why.starts_with("Limit(RecipeBytes"), "{why}");
    let starved = AdmissionLimits {
        decoded_bytes: 1,
        ..limits()
    };
    let (kind, why) = refusal(&starved);
    assert_eq!(kind, std::io::ErrorKind::OutOfMemory);
    assert!(why.contains("Bytes (used="), "{why}");
    crate::code_admission::read_stored_recipe(&store, root, &limits()).unwrap();
}

// 9389b + 9389f: an assembly record re-reads its recipe within the length and decode size
// admission recorded, so a stored recipe over either bound is refused, not decoded unbounded.
#[test]
fn recorded_recipe_reads_within_its_listed_length() {
    use hirsel_core_ir::release_recipe::ObjectRef;
    let harness = Harness::new(LARGE);
    let bytes = Fixture::leaf().recipe.encode();
    let store = CodeStore::new(harness.root());
    let stored = store.put(ObjectKind::Recipe, &bytes).unwrap();
    let decoded_limit = limits().decoded_bytes as u64;
    let record = |len, decoded_bytes| {
        crate::AssemblyRecord::new_packed(
            ObjectRef {
                hash: stored.hash,
                len,
            },
            ContentHash::default(),
            decoded_bytes,
            b"module",
        )
    };
    let error = record(stored.len - 1, decoded_limit)
        .read_recipe(&store)
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::OutOfMemory);
    assert!(
        error.to_string().starts_with("Limit(RecipeBytes"),
        "{error}"
    );
    let over_decode = record(stored.len, 1).read_recipe(&store).unwrap_err();
    assert_eq!(over_decode.kind(), std::io::ErrorKind::OutOfMemory);
    assert!(
        over_decode.to_string().contains("Bytes (used=")
            && over_decode.to_string().contains("limit=1"),
        "{over_decode}"
    );
    let zero_decode = record(stored.len, 0);
    assert!(
        crate::AssemblyRecord::decode(zero_decode.identity, &zero_decode.encode()).is_none(),
        "an assembly record with decoded_bytes == 0 must be refused"
    );
    record(stored.len, decoded_limit)
        .read_recipe(&store)
        .unwrap();
}

// 9389e + 9389f: the admission envelope governs new admissions only (launch.md), so a
// recipe admitted earlier still re-reads after the operator lowers `admission.decoded_bytes`
// below its decode: the record's own admitted `decoded_bytes` bounds the re-read, not the
// current setting.
#[test]
fn admitted_recipe_rereads_after_the_envelope_is_lowered() {
    use hirsel_core_ir::release_recipe::ObjectRef;
    let harness = Harness::new(LARGE);
    let bytes = Fixture::leaf().recipe.encode();
    let store = CodeStore::new(harness.root());
    let stored = store.put(ObjectKind::Recipe, &bytes).unwrap();
    let admitted = limits();
    crate::code_admission::read_stored_recipe(&store, stored.hash, &admitted).unwrap();
    let lowered = AdmissionLimits {
        decoded_bytes: 1,
        ..admitted
    };
    let error =
        crate::code_admission::read_stored_recipe(&store, stored.hash, &lowered).unwrap_err();
    assert!(error.to_string().contains("Bytes (used="), "{error}");
    let record = crate::AssemblyRecord::new_packed(
        ObjectRef {
            hash: stored.hash,
            len: stored.len,
        },
        ContentHash::default(),
        admitted.decoded_bytes as u64,
        b"module",
    );
    assert_eq!(record.read_recipe(&store).unwrap().encode(), bytes);
}

#[test]
fn recorded_closure_requires_the_current_annex() {
    let harness = Harness::new(LARGE);
    let fixture = Fixture::leaf();
    let passes = Verdicts::new(COMPILER);
    let admit = |fixture: &Fixture| {
        thread::scope(|scope| {
            let host = scope.spawn(|| {
                let mut connection = ControlConnection::accept(&harness.control).unwrap();
                let limits = limits();
                harness
                    .store
                    .admit_for_runtime(
                        &mut connection,
                        &limits,
                        deadline(&limits).unwrap(),
                        &NativeSemantics,
                        false,
                        None,
                        None,
                        None,
                        None,
                        &passes,
                    )
                    .map(|admitted| admitted.release().closure.clone())
            });
            fixture.send(&mut UnixStream::connect(harness.root.path().join("control")).unwrap());
            host.join().unwrap()
        })
    };
    let first = admit(&fixture).expect("cold closure");
    let second = admit(&fixture).expect("same closure");
    assert!(std::sync::Arc::ptr_eq(&first, &second));
    let mut changed = Fixture::leaf();
    let annex = changed.object(ObjectKind::Annex, vec![0xff]);
    changed.recipe.bodies[0].annex = annex;
    assert!(matches!(
        admit(&changed),
        Err(AdmissionError::Malformed(_) | AdmissionError::Unsupported(_))
    ));
}

#[test]
fn admission_refuses_a_substituted_prepared_library_digest() {
    let harness = Harness::new(LARGE);
    let mut fixture = Fixture::leaf();
    fixture.recipe.prepared = vec![ContentHash::of_bytes(b"unregistered checked library")];
    let error = failure(harness.admit(&fixture));
    assert!(
        matches!(error, AdmissionError::Binding("prepared library digest")),
        "{error}"
    );
}

fn registered_wf_checks(
    harness: &Harness,
    passes: &Verdicts,
    fixture: &Fixture,
) -> Result<u64, AdmissionError> {
    registered_with_limits(harness, passes, fixture, limits())
}

fn registered_with_limits(
    harness: &Harness,
    passes: &Verdicts,
    fixture: &Fixture,
    limits: AdmissionLimits,
) -> Result<u64, AdmissionError> {
    thread::scope(|scope| {
        let host = scope.spawn(|| {
            let mut connection = ControlConnection::accept(&harness.control).unwrap();
            crate::meter::trace::begin();
            let admitted = harness.store.admit_for_runtime(
                &mut connection,
                &limits,
                deadline(&limits).unwrap(),
                &NativeSemantics,
                false,
                None,
                None,
                None,
                None,
                passes,
            )?;
            assert_eq!(
                admitted.release().root(),
                Recipe::hash(&fixture.recipe.encode())
            );
            Ok(crate::meter::trace::work("admission body WF checks"))
        });
        fixture.send(&mut UnixStream::connect(harness.root.path().join("control")).unwrap());
        host.join().unwrap()
    })
}

/// Drive the runtime socket twice with the same pack, then repack one changed
/// byte. Dropping each release also drops its assembly input between requests.
#[test]
fn runtime_reuses_wf_for_authenticated_packed_bodies() {
    fn packed(literal: u8) -> (Fixture, Vec<u8>) {
        let mut fixture = Fixture::new("entry");
        let leaf = fixture.body(
            "leaf",
            "()",
            "",
            &format!("v0: u64 = const {literal}\nreturn"),
        );
        let target = fixture.group(&[(leaf, vec![])], 0);
        let entry = fixture.body("entry", "()", &uses("leaf"), "call f1 g0 ()\nreturn");
        fixture.recipe.exports[0].address =
            fixture.group(&[(entry, vec![Binding::External(target)])], 0);
        let bytes = |kind, hash| &fixture.objects[&ObjectKey { kind, hash }];
        let leaf_bytes = bytes(ObjectKind::Body, leaf.body.hash).clone();
        let mut builder = hirsel_core_ir::normal::PackedClosureBuilder::default();
        for pair in &fixture.recipe.bodies {
            builder
                .add_body(
                    pair.body.hash,
                    bytes(ObjectKind::Body, pair.body.hash),
                    bytes(ObjectKind::Annex, pair.annex.hash),
                )
                .unwrap();
        }
        let pack = fixture.object(
            ObjectKind::Body,
            packed::compress_pack(&builder.encode()).unwrap(),
        );
        fixture.recipe.packs.push(pack);
        for pair in &mut fixture.recipe.bodies {
            pair.pack = Some(0);
        }
        (fixture, leaf_bytes)
    }
    let harness = Harness::new(LARGE);
    let passes = Verdicts::new(COMPILER);
    let register = |fixture: &Fixture| registered_wf_checks(&harness, &passes, fixture).unwrap();
    let (mut original, before) = packed(1);
    let (changed, after) = packed(2);
    assert_eq!(before.len(), after.len());
    assert_eq!(
        before.iter().zip(after).filter(|(a, b)| **a != *b).count(),
        1
    );
    assert_eq!(register(&original), 2);
    assert_eq!(register(&original), 0);
    original.recipe.launch.root_limit += 1;
    assert_eq!(register(&original), 0);
    assert_eq!(register(&changed), 1);
}

#[test]
fn runtime_rechecks_wf_when_a_constant_binding_changes() {
    use hirsel_core_ir::{Static, StaticValue, static_data};
    let fixture = |bits, claimed: Option<ContentHash>| {
        let module = hirsel_core_ir::text::parse("core v1\nstatic d0 = computed u64 app@1/main/limit\nsig g0 = () -> ()\ninst n0 = app@1/main/entry [] []\nfn f0 = n0 g0 {\nb0:\n v0: ptr(static d0) = static d0\n return\n}").unwrap();
        let Static::Computed { ty, .. } = &module.statics[0] else {
            unreachable!()
        };
        let value = StaticValue::Bits(bits);
        let claim = claimed.unwrap_or_else(|| {
            static_data::value_hash(
                static_data::value_closure(&module, ty).unwrap(),
                ty,
                &value,
                &module.types,
                &hirsel_core_layout::compute(&module.types).unwrap(),
            )
        });
        let mut fixture = Fixture::new("entry");
        let body = fixture.module_body("entry", module, Vec::new());
        let object = fixture.object(
            ObjectKind::Value,
            static_data::encode_value_object(claim, &value),
        );
        fixture.recipe.values.push(object);
        fixture.recipe.exports[0].address =
            fixture.group(&[(body, vec![Binding::Value(claim)])], 0);
        (fixture, claim)
    };
    let harness = Harness::new(LARGE);
    let passes = Verdicts::new(COMPILER);
    let register = |fixture: &Fixture| registered_wf_checks(&harness, &passes, fixture);
    let (first, original_claim) = fixture(5, None);
    assert_eq!(register(&first).unwrap(), 1);
    assert_eq!(register(&first).unwrap(), 0);
    let (changed, _) = fixture(6, None);
    assert_eq!(first.recipe.bodies, changed.recipe.bodies);
    assert_eq!(register(&changed).unwrap(), 1);
    let (wrong_value, _) = fixture(6, Some(original_claim));
    assert!(matches!(
        register(&wrong_value),
        Err(AdmissionError::Binding(
            "a value object differs from the value its slot binds"
        ))
    ));
    assert_staging_empty(&harness.root());
    let restarted = Verdicts::new(COMPILER);
    assert_eq!(
        registered_wf_checks(&harness, &restarted, &first).unwrap(),
        1
    );
}

#[test]
fn runtime_pack_workers_preserve_cumulative_edges_and_verdicts() {
    let mut fixture = Fixture::new("entry");
    let leaf = fixture.body("leaf", "()", "", "return");
    let target = fixture.group(&[(leaf, vec![])], 0);
    let entry = fixture.body("entry", "()", &uses("leaf"), "call f1 g0 ()\nreturn");
    fixture.recipe.exports[0].address =
        fixture.group(&[(entry, vec![Binding::External(target)])], 0);
    let mut packs = Vec::new();
    for pair in [entry, leaf] {
        let mut builder = normal::PackedClosureBuilder::default();
        builder
            .add_body(
                pair.body.hash,
                &fixture.objects[&ObjectKey {
                    kind: ObjectKind::Body,
                    hash: pair.body.hash,
                }],
                &fixture.objects[&ObjectKey {
                    kind: ObjectKind::Annex,
                    hash: pair.annex.hash,
                }],
            )
            .unwrap();
        let pack = fixture.object(
            ObjectKind::Body,
            packed::compress_pack(&builder.encode()).unwrap(),
        );
        packs.push((pack, pair.body.hash));
    }
    packs.sort_by_key(|(pack, _)| pack.hash);
    for (pack, body) in packs {
        let row = fixture
            .recipe
            .bodies
            .iter_mut()
            .find(|r| r.body.hash == body)
            .unwrap();
        row.pack = Some(fixture.recipe.packs.len() as u32);
        fixture.recipe.packs.push(pack);
    }

    let harness = Harness::new(LARGE);
    let check = |passes, edges| {
        registered_with_limits(
            &harness,
            passes,
            &fixture,
            AdmissionLimits {
                decoded_bytes: 512 << 20,
                edges,
                ..limits()
            },
        )
    };
    // The group consumes one edge. The entry needs the other, even
    // when an even division between the packs would give it zero.
    let passes = Verdicts::new(COMPILER);
    assert_eq!(check(&passes, 2).unwrap(), 2);
    assert_eq!(check(&passes, 2).unwrap(), 0);
    let passes = Verdicts::new(COMPILER);
    assert_eq!(check(&passes, 64).unwrap(), 2);
    assert_eq!(check(&passes, 64).unwrap(), 0);
    let AdmissionError::Limit(Limit::Edges, ctx) = check(&passes, 1).unwrap_err() else {
        panic!("cached WF cannot bypass the cumulative edge limit");
    };
    assert_eq!(
        (ctx.used, ctx.limit, ctx.hash),
        (Some(2), Some(1), Some(entry.body.hash))
    );
}
