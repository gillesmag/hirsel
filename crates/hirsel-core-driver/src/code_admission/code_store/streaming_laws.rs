use super::*;
use std::fmt::Write as _;
use std::sync::Arc;

#[test]
fn concurrent_pack_readers_share_one_decoded_chunk() {
    let fixture = Fixture::leaf();
    let pair = fixture.recipe.bodies[0];
    let body = &fixture.objects[&ObjectKey {
        kind: ObjectKind::Body,
        hash: pair.body.hash,
    }];
    let annex = &fixture.objects[&ObjectKey {
        kind: ObjectKind::Annex,
        hash: pair.annex.hash,
    }];
    let mut builder = hirsel_core_ir::normal::PackedClosureBuilder::default();
    builder.add_body(pair.body.hash, body, annex).unwrap();
    let compressed = packed::compress_pack(&builder.encode()).unwrap();
    let kind = ObjectKind::Body;
    let hash = kind.hash(&compressed);
    let len = compressed.len() as u64;
    let source = BodySource::bundle(
        [(ObjectKey { kind, hash }, Arc::from(compressed))].into(),
        &[ObjectRef { hash, len }],
    );
    let ready = std::sync::Barrier::new(4);
    let packs = std::thread::scope(|scope| {
        let readers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    ready.wait();
                    source.load_pack(0).unwrap()
                })
            })
            .collect();
        readers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(packs.iter().all(|pack| Arc::ptr_eq(pack, &packs[0])));
    source.clear_pack_cache();
    assert!(!Arc::ptr_eq(&source.load_pack(0).unwrap(), &packs[0]));
}

#[test]
fn dev_request_keeps_verified_bytes_not_decoded_packs_between_phases() {
    let fixture = Fixture::leaf();
    let pair = fixture.recipe.bodies[0];
    let body = &fixture.objects[&ObjectKey {
        kind: ObjectKind::Body,
        hash: pair.body.hash,
    }];
    let annex = &fixture.objects[&ObjectKey {
        kind: ObjectKind::Annex,
        hash: pair.annex.hash,
    }];
    let mut builder = hirsel_core_ir::normal::PackedClosureBuilder::default();
    builder.add_body(pair.body.hash, body, annex).unwrap();
    let compressed = packed::compress_pack(&builder.encode()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = CodeStore::new(dir.path());
    let kind = ObjectKind::Body;
    let object = store.put(kind, &compressed).unwrap();
    let source = BodySource::store_request(store.clone(), None, &[object]);
    let hold = source.hold_request();
    let budget = crate::code_admission::limits::local_budget();
    source
        .read_held(kind, &object, &budget.debit(), |kind, object, budget| {
            read_stored_object(&store, kind, object, budget)
        })
        .unwrap();
    // Assembly uses the bytes admission authenticated, even if the store
    // cannot reopen the pack between phases.
    std::fs::remove_file(store.path(kind, object.hash)).unwrap();

    let first = source.load_pack(0).unwrap();
    let weak = Arc::downgrade(&first);
    assert_eq!(
        first.annex_bytes(first.find_body(pair.body.hash).unwrap()),
        annex
    );
    drop(first);
    source.clear_pack_cache();
    assert!(weak.upgrade().is_none(), "phase kept a decoded pack alive");
    let reread = source.load_pack(0).unwrap();
    assert_eq!(
        reread.annex_bytes(reread.find_body(pair.body.hash).unwrap()),
        annex
    );
    drop(hold);
    assert!(matches!(
        source.load_pack(0),
        Err(AdmissionError::Missing(_))
    ));
}

#[test]
fn retained_serve_entry_releases_its_wire_debit() {
    let mut fixture = Fixture::leaf();
    let pair = fixture.recipe.bodies[0];
    let body = &fixture.objects[&ObjectKey {
        kind: ObjectKind::Body,
        hash: pair.body.hash,
    }];
    let annex = &fixture.objects[&ObjectKey {
        kind: ObjectKind::Annex,
        hash: pair.annex.hash,
    }];
    let mut builder = hirsel_core_ir::normal::PackedClosureBuilder::default();
    builder.add_body(pair.body.hash, body, annex).unwrap();
    let compressed = packed::compress_pack(&builder.encode()).unwrap();

    let retained_bytes = |fixture: &Fixture| {
        let limits = crate::code_admission::limits::control_limits();
        let budget = budget(&limits, None);
        let held = budget.debit();
        let bytes = fixture.recipe.encode();
        let root = Recipe::hash(&bytes);
        let recipe = Recipe::decode(&bytes, &held).unwrap();
        let listing = listed_objects(root, &recipe, &limits, &held).unwrap();
        let before = held.used_bytes();
        let release = verify_release::<false>(
            root,
            bytes,
            recipe,
            &listing,
            &held,
            &NativeSemantics,
            VerifyCore::Admission,
            None,
            Arc::new(BodySource::none()),
            |kind, object, wire| {
                let bytes = &fixture.objects[&ObjectKey {
                    kind,
                    hash: object.hash,
                }];
                let mut copy = Vec::new();
                wire.reserve(&mut copy, bytes.len())?;
                copy.extend_from_slice(bytes);
                Ok(copy)
            },
        )
        .unwrap();
        let (_, annex) = &release.serve_entry;
        assert_eq!(annex.1.as_deref(), Some(&[][..]));
        held.used_bytes() - before
    };

    let loose = retained_bytes(&fixture);
    let pack = fixture.object(ObjectKind::Body, compressed);
    fixture.recipe.packs.push(pack);
    fixture.recipe.bodies[0].pack = Some(0);
    assert_eq!(retained_bytes(&fixture), loose);
}

#[test]
fn streaming_verify_bounds_live_decoded_bytes_and_formats_rich_limit_context() {
    // Build a 40-body chain where every body embeds a shared 48-row type graph.
    let mut type_defs = String::from("type t0 = own \"app@1/main/T0\" { v: u64 }\n");
    for i in 1..48 {
        writeln!(
            type_defs,
            "type t{i} = own \"app@1/main/T{i}\" {{ inner: t{} }}",
            i - 1
        )
        .unwrap();
    }
    let mut fixture = Fixture::new("entry");
    let count = 40usize;
    let mut prev_addr = None;
    let mut one_body_bytes = 0usize;
    for i in (0..count).rev() {
        let name = if i == 0 {
            "entry".to_owned()
        } else {
            format!("step_{i}")
        };
        let mut src = format!(
            "core v1\n{type_defs}sig g0 = () -> ()\ninst n0 = app@1/main/{name} [t47] []\n"
        );
        let slots = if prev_addr.is_some() {
            writeln!(src, "inst n1 = app@1/main/step_{} [t47] []", i + 1).unwrap();
            writeln!(src, "fn f0 = n0 g0 {{\nb0:\n  call f1 g0 ()\n  return\n}}").unwrap();
            writeln!(src, "fn f1 = n1 g0 extern").unwrap();
            vec![Binding::External(prev_addr.unwrap())]
        } else {
            writeln!(src, "fn f0 = n0 g0 {{\nb0:\n  return\n}}").unwrap();
            vec![]
        };
        let module = hirsel_core_ir::text::parse(&src).unwrap();
        let sources = hirsel_core_ir::source::SourceMap::default();
        let (encoded, mut annex) =
            hirsel_core_ir::normal::encode_with_annex(&module, FuncId(0), &sources.positions());
        if i == 0 {
            annex.1 = Some(Vec::new());
            annex.2 = Some(vec![0, 0, 0, 0, 1, 6]);
            fixture.recipe.exports[0].identity = hirsel_core_ir::normal::decode(
                &encoded.bytes,
                &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
            )
            .unwrap()
            .identity(
                FuncId(0),
                &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
            )
            .unwrap();
            fixture.recipe.exports[0].signature = hirsel_core_ir::normal::decode(
                &encoded.bytes,
                &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
            )
            .unwrap()
            .signature(
                FuncId(0),
                &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
            )
            .unwrap();
            fixture.recipe.launch.exit_status = false;
        }
        if one_body_bytes == 0 {
            let probe =
                hirsel_core_ir::decode::DecodeBudget::new(hirsel_core_ir::decode::DecodeLimits {
                    bytes: usize::MAX,
                    members: usize::MAX,
                    slots: usize::MAX,
                    depth: usize::MAX,
                    deadline: None,
                });
            let debit = probe.debit();
            let decoded = hirsel_core_ir::normal::decode(&encoded.bytes, &debit).unwrap();
            let _ = Annex::decode(&annex.encode(), &decoded.module, &debit).unwrap();
            one_body_bytes = probe.peak_bytes();
        }
        let body_ref = fixture.object(ObjectKind::Body, encoded.bytes);
        let annex_ref = fixture.object(ObjectKind::Annex, annex.encode());
        let pair = BodyRef::loose(body_ref, annex_ref);
        fixture.recipe.bodies.push(pair);
        prev_addr = Some(fixture.group(&[(pair, slots)], 0));
    }
    fixture.recipe.exports[0].address = prev_addr.unwrap();
    fixture.recipe.bodies.sort_by_key(|row| row.body.hash);

    // Monolithic decode of all 40 bodies simultaneously would require > 40 * one_body_bytes.
    // Streaming verification drops each body's Module+Annex after WF/slot/engine checks,
    // so it succeeds under a budget strictly smaller than half of 40 * one_body_bytes.
    let streaming_cap = one_body_bytes * 12;
    assert!(
        streaming_cap < one_body_bytes * count / 2,
        "test cap must be strictly below monolithic resident decode"
    );
    let store_dir = tempfile::tempdir().unwrap();
    let store = CodeStore::new(store_dir.path());
    for (&key, bytes) in &fixture.objects {
        store.put_addressed(key.kind, key.hash, bytes).unwrap();
    }
    let recipe_bytes = fixture.recipe.encode();
    let root = store.put(ObjectKind::Recipe, &recipe_bytes).unwrap().hash;

    let streaming_limits = AdmissionLimits {
        decoded_bytes: streaming_cap,
        ..crate::code_admission::limits::control_limits()
    };
    let verified = admit_local(COMPILER, &store, root, &streaming_limits, &NativeSemantics)
        .expect("streaming verification must fit well below monolithic decode bytes");
    assert_eq!(verified.body_count(), count);

    // Verify rich Limit Display context includes recipe, object_kind/hash, used, and limit.
    let too_tight = AdmissionLimits {
        decoded_bytes: one_body_bytes / 2,
        ..crate::code_admission::limits::control_limits()
    };
    let err = admit_local(COMPILER, &store, root, &too_tight, &NativeSemantics)
        .err()
        .expect("sub-single-body budget must refuse");
    let rendered = err.to_string();
    assert!(
        rendered.contains("Limit(DecodeBytes")
            && rendered.contains(&format!("recipe={root}"))
            && rendered.contains("object_kind=")
            && rendered.contains("hash=")
            && rendered.contains("used=")
            && rendered.contains(&format!("limit={}", too_tight.decoded_bytes)),
        "expected full C7 Limit context, got: {rendered}"
    );
}

/// A pack chunk ends after a member that member alone selects, so an edit of
/// one member's annex re-encodes exactly the chunk holding it and every other
/// chunk keeps its exact object. A resident publisher republishes those
/// chunks without encoding them (one encode on the second publication), and
/// its packs and assignment equal a non-resident publisher's. Oracle: the
/// member-local cut rule, and a fresh publisher's output for the same items.
#[test]
fn an_edited_member_reencodes_only_its_pack_chunk() {
    use crate::code_admission::packed::{PackItem, pack_body_bytes};
    let items = |edited: usize| -> Vec<PackItem> {
        (0..64)
            .map(|i| {
                let src = format!(
                    "core v1\nsig g0 = () -> ()\ninst n0 = app@1/main/f{i} [] []\nfn f0 = n0 g0 {{\nb0:\n  return\n}}\n"
                );
                let module = hirsel_core_ir::text::parse(&src).unwrap();
                let sources = hirsel_core_ir::source::SourceMap::default();
                let (encoded, _) = hirsel_core_ir::normal::encode_with_annex(
                    &module,
                    FuncId(0),
                    &sources.positions(),
                );
                // Equal lengths keep the edited member's own cut decision.
                let annex = vec![u8::from(i == edited); 48 << 10];
                let body = ObjectRef {
                    hash: ObjectKind::Body.hash(&encoded.bytes),
                    len: encoded.bytes.len() as u64,
                };
                let annex_ref = ObjectRef {
                    hash: ObjectKind::Annex.hash(&annex),
                    len: annex.len() as u64,
                };
                (body, annex_ref, Arc::from(encoded.bytes), annex.into())
            })
            .collect()
    };
    let dir = tempfile::tempdir().unwrap();
    let store = CodeStore::new(dir.path());
    let original = items(usize::MAX);
    let (before, initial) = pack_body_bytes(&store, original.clone()).unwrap();
    assert!(before.len() >= 4, "{} chunks", before.len());
    let edited = original
        .iter()
        .position(|(body, ..)| {
            initial
                .values()
                .filter(|&&pack| pack == initial[&body.hash])
                .count()
                > 1
        })
        .expect("a shared chunk");
    let (after, assignment) = pack_body_bytes(&store, items(edited)).unwrap();
    let kept = after.iter().filter(|pack| before.contains(pack)).count();
    assert_eq!((after.len(), kept), (before.len(), before.len() - 1));

    let durable = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    for resident in [
        CodeStore::new(durable.path()),
        CodeStore::cache(cache.path()).unwrap(),
    ] {
        let request = crate::working_sets::DevRequest::begin();
        pack_body_bytes(&resident, items(usize::MAX)).unwrap();
        resident.commit().unwrap();
        drop(request);
        let request = crate::working_sets::DevRequest::begin();
        crate::meter::trace::begin();
        let current = items(edited);
        let deferred = current
            .iter()
            .map(|(body, annex, ..)| (*body, *annex, None))
            .collect();
        let mut rebuilt = Vec::new();
        let (warm, warm_assignment) =
            crate::code_admission::packed::pack_bodies_with(&resident, deferred, |body, annex| {
                let (expected, sites, code, bytes) = &current[edited];
                assert_eq!((body, annex), (*expected, *sites));
                rebuilt.push(body);
                Ok((code.clone().into(), bytes.clone()))
            })
            .unwrap();
        assert_eq!(rebuilt, [current[edited].0]);
        assert!(crate::meter::trace::work("recipe neighbours unpacked") > 0);
        let encoded = crate::meter::trace::work("recipe packs encoded");
        drop(request);
        assert_eq!((&warm, &warm_assignment, encoded), (&after, &assignment, 1));
    }
}

/// A resident verifier replays a pack whose exact object it verified before,
/// with the same member table, instead of decoding it. It still reads and
/// hash-checks durable bytes, still refuses a recipe whose members disagree
/// with the pack, and keeps its previous frames when an admission fails.
/// An edited chunk authenticates each member and replays its verified pairs.
/// Oracle: the non-resident verifier's verdict on the same store and root.
#[test]
fn resident_admission_replays_unchanged_packs_and_keeps_durable_refusals() {
    use crate::code_admission::DevFrames;
    use crate::code_admission::packed::{PackItem, pack_body_bytes};
    use crate::meter::trace;
    use hirsel_core_ir::address::{Group, Member};
    use hirsel_core_ir::release_recipe::InlineGroup;
    use hirsel_core_ir::{StaticValue, static_data};

    let mut recipe = Fixture::new("entry").recipe;
    let mut items: Vec<PackItem> = Vec::new();
    let mut next = None;
    let mut entry = None;
    let mut leaf = None;
    // The leaf reads one computed constant (PROG-10); its group binds the
    // value's claim, and the recipe carries the value object.
    let mut constant = None;
    let claim_of = |module: &hirsel_core_ir::Module, value: &StaticValue| {
        let hirsel_core_ir::Static::Computed { ty, .. } = &module.statics[0] else {
            unreachable!("the leaf's first static is its constant")
        };
        let recipes = hirsel_core_layout::compute(&module.types).unwrap();
        let closure = static_data::value_closure(module, ty).unwrap();
        static_data::value_hash(closure, ty, value, &module.types, &recipes)
    };
    for i in (0..40).rev() {
        let is_leaf = next.is_none();
        let name = if i == 0 {
            "entry".to_owned()
        } else {
            format!("step_{i}")
        };
        let mut src = format!("core v1\nsig g0 = () -> ()\ninst n0 = app@1/main/{name} [] []\n");
        let slots = if let Some(next) = next {
            writeln!(src, "inst n1 = app@1/main/step_{} [] []", i + 1).unwrap();
            writeln!(src, "fn f0 = n0 g0 {{\nb0:\n  call f1 g0 ()\n  return\n}}").unwrap();
            writeln!(src, "fn f1 = n1 g0 extern").unwrap();
            vec![Binding::External(next)]
        } else {
            src = src.replacen(
                "core v1\n",
                "core v1\nstatic d0 = computed u64 app@1/main/limit\n",
                1,
            );
            writeln!(
                src,
                "fn f0 = n0 g0 {{\nb0:\n  v0: ptr(static d0) = static d0\n  return\n}}"
            )
            .unwrap();
            vec![]
        };
        let module = hirsel_core_ir::text::parse(&src).unwrap();
        let slots = if is_leaf {
            let claim = claim_of(&module, &StaticValue::Bits(5));
            constant = Some(claim);
            vec![Binding::Value(claim)]
        } else {
            slots
        };
        let sources = hirsel_core_ir::source::SourceMap::default();
        let (encoded, mut annex) =
            hirsel_core_ir::normal::encode_with_annex(&module, FuncId(0), &sources.positions());
        if i == 0 {
            annex.1 = Some(Vec::new());
            annex.2 = Some(vec![0, 0, 0, 0, 1, 6]);
            let mut decoded = hirsel_core_ir::normal::decode(
                &encoded.bytes,
                &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
            )
            .unwrap();
            recipe.exports[0].identity = decoded
                .identity(
                    FuncId(0),
                    &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
                )
                .unwrap();
            recipe.exports[0].signature = decoded
                .signature(
                    FuncId(0),
                    &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
                )
                .unwrap();
            recipe.launch.exit_status = false;
            entry = Some(ObjectKind::Body.hash(&encoded.bytes));
        }
        let annex = annex.encode();
        let body = ObjectRef {
            hash: ObjectKind::Body.hash(&encoded.bytes),
            len: encoded.bytes.len() as u64,
        };
        if is_leaf {
            leaf = Some(body.hash);
        }
        let annex_ref = ObjectRef {
            hash: ObjectKind::Annex.hash(&annex),
            len: annex.len() as u64,
        };
        let group = Group {
            members: vec![Member {
                body: body.hash,
                slots,
            }],
        };
        let inline = InlineGroup::from_group(Group::hash(&group.encode()), &group).unwrap();
        next = Some(Group::member_address(inline.hash, 0));
        recipe.inline_groups.push(inline);
        recipe.bodies.push(BodyRef::loose(body, annex_ref));
        items.push((body, annex_ref, encoded.bytes.into(), annex.into()));
    }
    recipe.exports[0].address = next.unwrap();
    recipe.inline_groups.sort_by_key(|g| g.hash);
    recipe.bodies.sort_by_key(|b| b.body.hash);
    items.sort_by_key(|item| item.0.hash);

    // Four packs of ten members; exactly one holds the Serve entry.
    let dir = tempfile::tempdir().unwrap();
    let store = CodeStore::new(dir.path());
    let publish_packs = |recipe: &mut Recipe, items: &[PackItem]| {
        let mut packs = Vec::new();
        for chunk in items.chunks(10) {
            let (chunk_packs, _) = pack_body_bytes(&store, chunk.to_vec()).unwrap();
            assert_eq!(chunk_packs.len(), 1);
            packs.push((
                chunk_packs[0],
                chunk.iter().map(|item| item.0.hash).collect::<Vec<_>>(),
            ));
        }
        packs.sort_by_key(|(pack, _)| pack.hash);
        for pair in &mut recipe.bodies {
            pair.pack = packs
                .iter()
                .position(|(_, bodies)| bodies.contains(&pair.body.hash))
                .map(|idx| idx as u32);
        }
        recipe.packs = packs.iter().map(|(pack, _)| *pack).collect();
    };
    publish_packs(&mut recipe, &items);
    let claim = constant.unwrap();
    let value_object = |value: &StaticValue| {
        store
            .put(
                ObjectKind::Value,
                &static_data::encode_value_object(claim, value),
            )
            .unwrap()
    };
    recipe.values = vec![value_object(&StaticValue::Bits(5))];
    let put = |recipe: &hirsel_core_ir::release_recipe::Recipe| {
        store
            .put(ObjectKind::Recipe, &recipe.encode())
            .unwrap()
            .hash
    };
    let root = put(&recipe);
    let limits = crate::code_admission::limits::local_admission_limits();
    let compiler = std::cell::Cell::new(COMPILER);
    let cold = |root| {
        admit_local(compiler.get(), &store, root, &limits, &NativeSemantics)
            .map(|v| v.body_count())
            .map_err(|e| format!("{e:?}"))
    };
    let mut frames = DevFrames::default();
    let mut resident = |root| {
        trace::begin();
        let verdict = frames
            .admit(compiler.get(), &store, root)
            .map(|v| v.body_count())
            .map_err(|e| format!("{e:?}"));
        let work = [
            "admission packs reused",
            "admission packs decoded",
            "admission packed pairs replayed",
            "admission constant pairs replayed",
        ]
        .map(trace::work);
        (verdict, work)
    };

    // The Serve entry's chunk replays too: the session kept the entry's decode.
    // The leaf's constant slot binds again without its decode.
    assert_eq!(resident(root), (Ok(40), [0, 4, 0, 0]));
    assert_eq!(resident(root), (Ok(40), [4, 0, 0, 1]));

    // A member whose annex differs from the pack's row: the table differs, so
    // the pack decodes and refuses exactly as a cold verifier does. The failed
    // admission keeps the previous frames.
    let mut tampered = recipe.clone();
    tampered.bodies[0].annex.hash.0[0] ^= 1;
    let tampered = put(&tampered);
    let refusal = cold(tampered);
    assert!(refusal.is_err());
    assert_eq!(resident(tampered).0, refusal);
    assert_eq!(resident(root), (Ok(40), [4, 0, 0, 1]));

    let entry_pack = recipe
        .bodies
        .iter()
        .find(|pair| Some(pair.body.hash) == entry)
        .unwrap()
        .pack;
    // Edit a member of a chunk this session replayed whole, so repacking forces
    // exactly that chunk through decoding while its other nine members keep
    // their verified pairs. The entry's chunk is left alone, and the leaf has
    // no call row to edit.
    let index = items
        .iter()
        .position(|item| {
            Some(item.0.hash) != leaf
                && recipe
                    .bodies
                    .iter()
                    .any(|pair| pair.body.hash == item.0.hash && pair.pack != entry_pack)
        })
        .unwrap();
    let mut edit = recipe.clone();
    let mut annex = Annex::read_frame(
        &items[index].3,
        2,
        &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
    )
    .unwrap();
    annex.0[0].as_mut().unwrap().cold_calls[0] = true;
    items[index].3 = annex.encode().into();
    let annex_ref = ObjectRef {
        hash: ObjectKind::Annex.hash(&items[index].3),
        len: items[index].3.len() as u64,
    };
    assert_ne!(items[index].1, annex_ref);
    items[index].1 = annex_ref;
    publish_packs(&mut edit, &items);

    // The pair is still claimed under its previous digest. The new pack's
    // address alone cannot authenticate its individual members.
    let wrong_member = put(&edit);
    let refusal = cold(wrong_member);
    assert!(refusal.is_err());
    assert_eq!(resident(wrong_member).0, refusal);
    // The decoded edited chunk replays its nine reusable members; the three
    // untouched chunks replay whole.
    let work = [3, 1, 9, 1];
    edit.bodies[index].annex = annex_ref;
    let edited_root = put(&edit);
    assert_eq!(cold(edited_root), Ok(40));
    assert_eq!(resident(edited_root), (Ok(40), work));
    assert_eq!(resident(root), (Ok(40), work));

    // An input of the leaf's constant-slot pair other than its body and annex
    // changes: the replay misses and the verdict is the cold verifier's.
    // The value object its claim names holds another value.
    let mut rebound = recipe.clone();
    rebound.values = vec![value_object(&StaticValue::Bits(6))];
    let rebound = put(&rebound);
    let refusal = cold(rebound);
    assert!(refusal.is_err());
    assert_eq!(resident(rebound), (refusal, [4, 0, 0, 0]));
    assert_eq!(resident(root), (Ok(40), [4, 0, 0, 1]));
    // Another compiler checks the same recipe from no facts, and the facts it
    // leaves are not this compiler's.
    compiler.set(hirsel_core_ids::CompilerIdentity::new(
        ContentHash::of_bytes(b"another compiler"),
    ));
    assert_eq!(cold(root), Ok(40));
    assert_eq!(resident(root), (Ok(40), [0, 4, 0, 0]));
    compiler.set(COMPILER);
    assert_eq!(resident(root), (Ok(40), [0, 4, 0, 0]));
    assert_eq!(resident(root), (Ok(40), [4, 0, 0, 1]));

    // Durable bytes of a replayable pack changed on disk: still refused.
    let entry = recipe
        .bodies
        .iter()
        .find(|pair| Some(pair.body.hash) == entry)
        .unwrap();
    let reused = (0..recipe.packs.len() as u32)
        .find(|&idx| Some(idx) != entry.pack)
        .unwrap();
    let path = store.path(ObjectKind::Body, recipe.packs[reused as usize].hash);
    let mut bytes = std::fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, bytes).unwrap();
    let refusal = cold(root);
    assert!(refusal.is_err());
    assert_eq!(resident(root).0, refusal);
}

#[test]
fn packed_closure_and_inline_groups_collapse_objects_and_bytes_with_exact_refusals() {
    use hirsel_core_ir::address::{Group, Member};
    use hirsel_core_ir::normal::PackedClosureBuilder;
    use hirsel_core_ir::release_recipe::InlineGroup;

    let mut type_defs = String::from("type t0 = own \"app@1/main/T0\" { v: u64 }\n");
    for i in 1..48 {
        writeln!(
            type_defs,
            "type t{i} = own \"app@1/main/T{i}\" {{ inner: t{} }}",
            i - 1
        )
        .unwrap();
    }
    let count = 40usize;
    let mut recipe = Fixture::new("entry").recipe;
    let mut prev_addr = None;
    let mut one_body_bytes = 0usize;
    let mut loose_body_annex_bytes = 0usize;
    let mut total_loose_bytes = 0usize;
    let mut to_pack = Vec::new();

    for i in (0..count).rev() {
        let name = if i == 0 {
            "entry".to_owned()
        } else {
            format!("step_{i}")
        };
        let mut src = format!(
            "core v1\n{type_defs}sig g0 = () -> ()\ninst n0 = app@1/main/{name} [t47] []\n"
        );
        let slots = if let Some(next) = prev_addr {
            writeln!(src, "inst n1 = app@1/main/step_{} [t47] []", i + 1).unwrap();
            writeln!(src, "fn f0 = n0 g0 {{\nb0:\n  call f1 g0 ()\n  return\n}}").unwrap();
            writeln!(src, "fn f1 = n1 g0 extern").unwrap();
            vec![Binding::External(next)]
        } else {
            writeln!(src, "fn f0 = n0 g0 {{\nb0:\n  return\n}}").unwrap();
            vec![]
        };
        let module = hirsel_core_ir::text::parse(&src).unwrap();
        let sources = hirsel_core_ir::source::SourceMap::default();
        let (encoded, mut annex) =
            hirsel_core_ir::normal::encode_with_annex(&module, FuncId(0), &sources.positions());
        if i == 0 {
            annex.1 = Some(Vec::new());
            annex.2 = Some(vec![0, 0, 0, 0, 1, 6]);
            let mut decoded = hirsel_core_ir::normal::decode(
                &encoded.bytes,
                &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
            )
            .unwrap();
            recipe.exports[0].identity = decoded
                .identity(
                    FuncId(0),
                    &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
                )
                .unwrap();
            recipe.exports[0].signature = decoded
                .signature(
                    FuncId(0),
                    &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
                )
                .unwrap();
            recipe.launch.exit_status = false;
        }
        let annex_bytes = annex.encode();
        if one_body_bytes == 0 {
            let probe =
                hirsel_core_ir::decode::DecodeBudget::new(hirsel_core_ir::decode::DecodeLimits {
                    bytes: usize::MAX,
                    members: usize::MAX,
                    slots: usize::MAX,
                    depth: usize::MAX,
                    deadline: None,
                });
            let debit = probe.debit();
            let decoded = hirsel_core_ir::normal::decode(&encoded.bytes, &debit).unwrap();
            let _ = Annex::decode(&annex_bytes, &decoded.module, &debit).unwrap();
            one_body_bytes = probe.peak_bytes();
        }
        let body_hash = ObjectKind::Body.hash(&encoded.bytes);
        let body_ref = ObjectRef {
            hash: body_hash,
            len: encoded.bytes.len() as u64,
        };
        let annex_ref = ObjectRef {
            hash: ObjectKind::Annex.hash(&annex_bytes),
            len: annex_bytes.len() as u64,
        };
        let group = Group {
            members: vec![Member {
                body: body_hash,
                slots,
            }],
        };
        let group_bytes = group.encode();
        loose_body_annex_bytes += encoded.bytes.len() + annex_bytes.len();
        total_loose_bytes += encoded.bytes.len() + annex_bytes.len() + group_bytes.len();
        let inline = InlineGroup::from_group(Group::hash(&group_bytes), &group).unwrap();
        prev_addr = Some(Group::member_address(inline.hash, 0));
        recipe.inline_groups.push(inline);
        recipe.bodies.push(BodyRef::loose(body_ref, annex_ref));
        to_pack.push((
            body_ref,
            annex_ref,
            encoded.bytes.into(),
            annex_bytes.into(),
        ));
    }
    recipe.exports[0].address = prev_addr.unwrap();
    recipe.inline_groups.sort_by_key(|g| g.hash);
    recipe.bodies.sort_by_key(|b| b.body.hash);

    let store_dir = tempfile::tempdir().unwrap();
    let store = CodeStore::new(store_dir.path());
    let (packs, body_to_pack) =
        crate::code_admission::packed::pack_body_bytes(&store, to_pack.clone()).unwrap();
    assert!(
        !packs.is_empty() && packs.len() <= 4,
        "40-body closure collapses into a handful of pack chunks (got {})",
        packs.len()
    );
    assert!(recipe.groups.is_empty(), "all 1-member groups are inline");
    assert_eq!(recipe.inline_groups.len(), count);
    for pair in &mut recipe.bodies {
        pair.pack = Some(body_to_pack[&pair.body.hash]);
    }
    recipe.packs = packs;
    let recipe_bytes = recipe.encode();
    let root = store.put(ObjectKind::Recipe, &recipe_bytes).unwrap().hash;

    // A few pack objects + recipe vs 120 loose objects (40 bodies + 40 annexes + 40 groups).
    let pack_bytes: usize = recipe.packs.iter().map(|p| p.len as usize).sum();
    let total_packed_bytes = recipe_bytes.len() + pack_bytes;
    assert!(
        pack_bytes * 15 <= loose_body_annex_bytes,
        "expected >= 15x packed body+annex reduction (loose={loose_body_annex_bytes}, pack={pack_bytes})"
    );
    assert!(
        total_packed_bytes * 6 <= total_loose_bytes,
        "expected >= 6x total closure wire reduction incl. recipe (loose={total_loose_bytes}, packed={total_packed_bytes})"
    );

    // Streaming admission fits under tight decode budget and Publication::open decodes cleanly.
    let streaming_limits = AdmissionLimits {
        decoded_bytes: one_body_bytes * 12,
        timeout: Some(std::time::Duration::from_secs(30)),
        ..crate::code_admission::limits::control_limits()
    };
    let verified = admit_local(COMPILER, &store, root, &streaming_limits, &NativeSemantics)
        .expect("packed closure admits under streaming decode budget");
    assert_eq!(verified.body_count(), count);
    // A cold local pack must still consult the embedding engine after the
    // independent body checks. Both the shared-budget and local paths refuse
    // the return terminator, including when a worker has seen that tag before.
    let no_return = TestSemantics {
        version: 1,
        disabled: Some(EngineTag::Terminator(
            hirsel_core_ir::normal::terminator_tag(&hirsel_core_ir::Terminator::Return(
                hirsel_core_ir::PoolRange::new(0, 0),
            )),
        )),
    };
    for limits in [
        streaming_limits,
        crate::code_admission::limits::local_admission_limits(),
    ] {
        assert!(matches!(
            admit_local_serving(COMPILER, &store, root, &limits, &no_return),
            Err(AdmissionError::Unsupported("engine operation tag"))
        ));
    }
    let _pub_from_verified = crate::Publication::from_verified(verified);
    let _pub_open = crate::Publication::open(COMPILER, &store, root, &streaming_limits)
        .expect("Publication::open unpacks packed closure");

    // The standalone receiver admits and retains the same packed closure.
    use hirsel_code_admission::publication::bundle_key;
    use hirsel_code_admission_host::admit_publication;
    let bundle = export_bundle(COMPILER, &store, root, &streaming_limits, &NativeSemantics)
        .expect("the host exports a checked bundle");
    let key = bundle_key(ObjectKind::Recipe, root);
    let retained = admit_publication(COMPILER, bundle.as_slice(), key, &streaming_limits)
        .expect("the retain helper admits the same bundle");
    assert_eq!(retained.root(), key);
    assert_eq!(retained.len(), recipe.packs.len() + 1);
    retained
        .visit(|key, bytes| {
            let kind = ObjectKind::from_code(key.kind).unwrap();
            assert_eq!(kind.hash(bytes).0, key.digest);
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap();

    // Socket admission transfers ONLY the pack chunks over the wire.
    let harness = Harness::new(1 << 24);
    let admitted = harness
        .run(streaming_limits.clone(), &NativeSemantics, |peer| {
            send_release(peer, &store, root, &streaming_limits).unwrap();
        })
        .expect("socket admission of packed closure");
    assert_eq!(admitted.staged_objects().count(), recipe.packs.len());
    assert_eq!(admitted.release().body_count(), count);
    drop(admitted);

    // Adversarial refusal 1: corrupt zstd pack payload (with valid outer hash).
    let mut bad_zstd = recipe.clone();
    bad_zstd.packs[0] = store.put(ObjectKind::Body, b"not a zstd frame").unwrap();
    let bad_root = store
        .put(ObjectKind::Recipe, &bad_zstd.encode())
        .unwrap()
        .hash;
    assert!(matches!(
        admit_local(
            COMPILER,
            &store,
            bad_root,
            &streaming_limits,
            &NativeSemantics
        ),
        Err(AdmissionError::Malformed(_))
    ));

    // Adversarial refusal 2: pack contains an extra body not listed in recipe.bodies.
    let mut extra_builder = PackedClosureBuilder::default();
    for (body_ref, _, body, annex) in &to_pack {
        if body_to_pack[&body_ref.hash] == 0 {
            extra_builder.add_body(body_ref.hash, body, annex).unwrap();
        }
    }
    let extra_hash = ContentHash([0xee; 32]);
    extra_builder
        .add_body(extra_hash, &to_pack[0].2, &to_pack[0].3)
        .unwrap();
    let extra_frame =
        crate::code_admission::packed::compress_pack(&extra_builder.encode()).unwrap();
    let mut extra_pack_recipe = recipe.clone();
    extra_pack_recipe.packs[0] = store.put(ObjectKind::Body, &extra_frame).unwrap();
    let extra_root = store
        .put(ObjectKind::Recipe, &extra_pack_recipe.encode())
        .unwrap()
        .hash;
    assert!(matches!(
        admit_local(COMPILER, &store, extra_root, &streaming_limits, &NativeSemantics),
        Err(AdmissionError::Extra(h)) if h == extra_hash
    ));

    // Adversarial refusal 3: unreachable inline group.
    let mut extra_inline = recipe.clone();
    let extra_group = Group {
        members: vec![Member {
            body: recipe.bodies[0].body.hash,
            slots: vec![Binding::External(ContentHash([0xaa; 32]))],
        }],
    };
    let inline = InlineGroup::from_group(Group::hash(&extra_group.encode()), &extra_group).unwrap();
    let extra_inline_hash = inline.hash;
    extra_inline.inline_groups.push(inline);
    extra_inline.inline_groups.sort_by_key(|g| g.hash);
    let extra_inline_root = store
        .put(ObjectKind::Recipe, &extra_inline.encode())
        .unwrap()
        .hash;
    assert!(matches!(
        admit_local(COMPILER, &store, extra_inline_root, &streaming_limits, &NativeSemantics),
        Err(AdmissionError::Extra(h)) if h == extra_inline_hash
    ));

    // Adversarial refusal 4: tampered inline group hash.
    let mut bad_inline_hash = recipe.clone();
    bad_inline_hash.inline_groups[0].hash.0[0] ^= 1;
    bad_inline_hash.inline_groups.sort_by_key(|g| g.hash);
    let bad_inline_root = store
        .put(ObjectKind::Recipe, &bad_inline_hash.encode())
        .unwrap()
        .hash;
    assert!(matches!(
        admit_local(
            COMPILER,
            &store,
            bad_inline_root,
            &streaming_limits,
            &NativeSemantics
        ),
        Err(AdmissionError::Malformed(_))
    ));
}
