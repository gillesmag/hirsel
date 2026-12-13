use super::*;
use crate::decode::{DecodeBudget, DecodeLimit, DecodeLimits};
use hirsel_core_ids::DefPath;
use hirsel_core_layout::abi_layout::contained_v3;

#[test]
fn release_recipe_canonical_frame() {
    let recipe = Recipe {
        exports: vec![Export::serve(
            Identity::plain(DefPath::from_full("app@1/main/main").unwrap()),
            ContentHash([1; 32]),
            ContentHash([11; 32]),
            Serve::Program,
        )],
        groups: vec![ObjectRef {
            hash: ContentHash([2; 32]),
            len: 300,
        }],
        inline_groups: vec![],
        packs: vec![],
        bodies: vec![
            BodyRef {
                body: ObjectRef {
                    hash: ContentHash([3; 32]),
                    len: 5,
                },
                annex: ObjectRef {
                    hash: ContentHash([4; 32]),
                    len: 6,
                },
                pack: None,
            },
            BodyRef {
                body: ObjectRef {
                    hash: ContentHash([5; 32]),
                    len: 7,
                },
                annex: ObjectRef {
                    hash: ContentHash([6; 32]),
                    len: 8,
                },
                pack: None,
            },
        ],
        sources: vec![SourceRow {
            path: "app/main.hirsel".into(),
            digest: ContentHash([13; 32]),
        }],
        values: vec![ObjectRef {
            hash: ContentHash([9; 32]),
            len: 13,
        }],
        foreign_modules: vec![ForeignLeaf {
            module: DefPath::from_full("lib@1/native").unwrap(),
            symbols: "hfl_".into(),
            code: ForeignCode::Native {
                thread: ForeignThread::Own,
                targets: vec![ForeignTarget {
                    target: "target".into(),
                    archive: ObjectRef {
                        hash: ContentHash([7; 32]),
                        len: 11,
                    },
                    system: vec!["vulkan".into()],
                }],
            },
            functions: vec![ForeignFunction {
                identity: Identity::plain(DefPath::from_full("lib@1/native/open").unwrap()),
                header: "fn()".into(),
            }],
        }],
        foreign_archives: vec![
            ObjectRef {
                hash: ContentHash([7; 32]),
                len: 11,
            },
            ObjectRef {
                hash: ContentHash([8; 32]),
                len: 12,
            },
        ],
        root_reaches_native: true,
        opaque_spawns: vec![],
        prepared: vec![ContentHash([12; 32])],
        toolchain: vec![
            PackageId {
                name: "runner".into(),
                version: "1".into(),
            },
            PackageId {
                name: "store".into(),
                version: "1".into(),
            },
        ],
        launch: Launch {
            backend: Backend::Cranelift,
            target: "target".into(),
            root_limit: 9,
            n_place: 10,
            exit_status: true,
            accepts_place_links: true,
            sizing: Some(vec![0x21, 0x22]),
            grants: vec![
                GrantBinding {
                    ordinal: 2,
                    kind: GrantKind::Dir,
                    values: vec!["a".into(), "b".into()],
                    archive: None,
                    policy: None,
                },
                GrantBinding {
                    ordinal: 3,
                    kind: GrantKind::Foreign,
                    values: vec!["lib@1/wrapper/Audit".into()],
                    archive: Some(ObjectRef {
                        hash: ContentHash([8; 32]),
                        len: 12,
                    }),
                    policy: None,
                },
            ],
        },
    };
    // Independent frame, including two-byte ULEB for the group's length.
    let mut bytes = b"HIRRECIP\0\x10\0".to_vec();
    let normal_form = bytes.len();
    bytes.extend_from_slice(&crate::normal::VERSION.to_le_bytes());
    bytes.extend_from_slice(b"\x01\x04main\0");
    let tag = bytes.len();
    bytes.extend_from_slice(b"\0\x0fapp@1/main/main\0\0");
    bytes.extend_from_slice(&[1; 32]);
    bytes.extend_from_slice(&[11; 32]);
    bytes.push(1);
    bytes.extend_from_slice(&[2; 32]);
    let length = bytes.len();
    bytes.extend_from_slice(&[0xac, 0x02, 0, 0, 2]);
    for (body_hash, body_size, annex_hash, annex_size) in [(3, 5, 4, 6), (5, 7, 6, 8)] {
        bytes.extend_from_slice(&[body_hash; 32]);
        bytes.push(body_size);
        bytes.extend_from_slice(&[annex_hash; 32]);
        bytes.push(annex_size);
        bytes.push(0);
    }
    bytes.extend_from_slice(b"\x01\x0fapp/main.hirsel");
    bytes.extend_from_slice(&[13; 32]);
    bytes.push(1);
    bytes.extend_from_slice(&[9; 32]);
    bytes.push(13);
    bytes.extend_from_slice(b"\x01\x0clib@1/native\x04hfl_\0\x01\x01\x06target");
    bytes.extend_from_slice(&[7; 32]);
    bytes.extend_from_slice(b"\x0b\x01\x06vulkan\x01\x11lib@1/native/open\0\0\x04fn()");
    bytes.push(2);
    for (hash, size) in [(7, 11), (8, 12)] {
        bytes.extend_from_slice(&[hash; 32]);
        bytes.push(size);
    }
    bytes.push(1);
    bytes.push(0);
    bytes.extend_from_slice(b"\x02\x06runner\x011\x05store\x011");
    bytes.push(1);
    bytes.extend_from_slice(&[12; 32]);
    bytes.extend_from_slice(b"\0\x06target");
    bytes.extend_from_slice(&9u64.to_le_bytes());
    bytes.extend_from_slice(&10u64.to_le_bytes());
    bytes.extend_from_slice(
        b"\x01\x01\x02\x02\0\x02\x01a\x01b\x03\x0c\x01\x13lib@1/wrapper/Audit\x01",
    );
    bytes.extend_from_slice(&[8; 32]);
    bytes.push(12);
    bytes.extend_from_slice(b"\x01\x02\x21\x22");
    let decode = |bytes: &[u8]| Recipe::decode(bytes, &DecodeBudget::fixture().debit());
    assert_eq!(recipe.encode(), bytes);
    assert_eq!(decode(&bytes), Ok(recipe.clone()));
    // A verified publication may omit a Hub slot or bind one valid registered name.
    let mut named = recipe.clone();
    named.launch.grants[0].kind = GrantKind::Hub;
    for (names, accepted) in [
        (vec![], true),
        (vec!["complete"], true),
        (vec!["Complete"], false),
        (vec!["complete", "other"], false),
    ] {
        named.launch.grants[0].values = names.into_iter().map(String::from).collect();
        let parsed = decode(&named.encode());
        if accepted {
            assert_eq!(parsed, Ok(named.clone()));
        } else {
            assert_eq!(parsed, Err(invalid("a Hub grant takes one entry name")));
        }
    }
    let mut obsolete_body = bytes.clone();
    obsolete_body[normal_form..normal_form + 2]
        .copy_from_slice(&(crate::normal::VERSION - 1).to_le_bytes());
    assert_eq!(
        decode(&obsolete_body),
        Err(DecodeError::Unsupported(
            "recipe normal-form version. Republish from source"
        ))
    );

    // Change only the Serve role data. Independently encode each private
    // member to catch field reordering as well as a dropped address.
    let mut placed = recipe.clone();
    let member = |name, value| MemberBinding {
        identity: Identity::plain(DefPath::from_full(name).unwrap()),
        address: ContentHash([value; 32]),
    };
    placed.exports[0].role = Role::Serve(Serve::Place(Box::new(Placement {
        registration: member("app@1/main/register", 21),
        schema: member("app@1/main/schema", 22),
        factory: member("app@1/main/factory", 23),
        activation: member("app@1/main/register$pack_place_bind", 24),
    })));
    let mut placement = vec![1];
    for (path, address) in [
        ("app@1/main/register", 21),
        ("app@1/main/schema", 22),
        ("app@1/main/factory", 23),
        ("app@1/main/register%24pack_place_bind", 24),
    ] {
        placement.push(path.len() as u8);
        placement.extend_from_slice(path.as_bytes());
        placement.extend_from_slice(&[0, 0]);
        placement.extend_from_slice(&[address; 32]);
    }
    let mut placed_bytes = bytes.clone();
    placed_bytes.splice(tag..=tag, placement);
    assert_eq!(placed.encode(), placed_bytes);
    assert_eq!(decode(&placed_bytes), Ok(placed));
    placed_bytes[tag] = 2;
    assert_eq!(
        decode(&placed_bytes),
        Err(DecodeError::Unsupported("Serve variant"))
    );

    // FFI-16: a contained leaf holds its module row and import table in place
    // of the thread byte and archive table.
    let mut contained = recipe.clone();
    let target = member("lib@1/host/tick", 9);
    contained.foreign_modules[0].code = ForeignCode::Wasm {
        module: ObjectRef {
            hash: ContentHash([7; 32]),
            len: 11,
        },
        imports: ContainedImports {
            rows: vec![ContainedImport {
                namespace: "host".into(),
                field: "tick".into(),
                params: vec![contained_v3::Lane::I32, contained_v3::Lane::F64],
                result: Some(contained_v3::Lane::I64),
                target: target.clone(),
            }],
        },
    };
    // Version 1, ABI 3, meter 1, unit state, one row: "host", "tick", lanes
    // (i32, f64) -> i64, then the target's binding.
    let mut rows = vec![
        1, 3, 1, 0, 1, 4, b'h', b'o', b's', b't', 4, b't', b'i', b'c', b'k',
    ];
    rows.extend_from_slice(&[2, 1, 6, 3]);
    target.encode(&mut rows);
    let table = b"hfl_\0\x01\x01\x06target";
    let at = bytes.windows(table.len()).position(|w| w == table).unwrap() + 4;
    let mut wasm = bytes.clone();
    // Replace native containment (0), thread byte (1), row count (1), target text (\x06target)
    // and the system-library list (\x01\x06vulkan) after the 33-byte archive ref.
    let system_at = at + 10 + 33;
    wasm.splice(system_at..system_at + 8, []);
    wasm.splice(at..at + 10, [1]);
    let after = at + 1 + 33;
    wasm.splice(after..after, rows);
    assert_eq!(contained.encode(), wasm);
    assert_eq!(decode(&wasm), Ok(contained));
    wasm[at] = 2;
    assert_eq!(decode(&wasm), Err(invalid("invalid foreign containment")));

    for obsolete in [4, 5, 6, 7, 8, 9, 10, 11] {
        let mut retired = bytes.clone();
        retired[9] = obsolete;
        assert_eq!(
            decode(&retired),
            Err(DecodeError::Unsupported("code frame version"))
        );
    }

    // Inline 1-member non-recursive group round-trips and validates hash & bindings.
    let mut inlined = recipe.clone();
    let inline_group = Group {
        members: vec![Member {
            body: ContentHash([3; 32]),
            slots: vec![Binding::Builtin(1)],
        }],
    };
    let inline_hash = Group::hash(&inline_group.encode());
    inlined.inline_groups = vec![InlineGroup::from_group(inline_hash, &inline_group).unwrap()];
    inlined.packs = vec![ObjectRef {
        hash: ContentHash([15; 32]),
        len: 99,
    }];
    inlined.bodies[0].pack = Some(0);
    assert_eq!(decode(&inlined.encode()), Ok(inlined.clone()));

    let mut mixed = inlined.clone();
    let mut wide = inline_group.clone();
    wide.members[0].slots = vec![Binding::External(ContentHash([7; 32])); 127];
    wide.members[0]
        .slots
        .push(Binding::Value(ContentHash([8; 32])));
    let wide_hash = Group::hash(&wide.encode());
    mixed
        .inline_groups
        .push(InlineGroup::from_group(wide_hash, &wide).unwrap());
    mixed.inline_groups.sort_by_key(|g| g.hash);
    mixed.groups.push(ObjectRef {
        hash: ContentHash([255; 32]),
        len: 32,
    });
    assert_eq!(decode(&mixed.encode()), Ok(mixed.clone()));
    mixed.groups.insert(
        1,
        ObjectRef {
            hash: mixed.inline_groups[1].hash,
            len: 32,
        },
    );
    assert_eq!(
        decode(&mixed.encode()),
        Err(invalid("duplicate group hash across loose and inline"))
    );

    let mut bad_hash = inlined.clone();
    bad_hash.inline_groups[0].hash.0[0] ^= 1;
    assert_eq!(
        decode(&bad_hash.encode()),
        Err(invalid("inline group hash mismatch"))
    );

    let mut bad_internal = inlined.clone();
    bad_internal.inline_groups[0].slots = vec![Binding::Internal(0)];
    assert_eq!(
        decode(&bad_internal.encode()),
        Err(invalid("inline group may not carry internal binding"))
    );

    let mut bad_pack = inlined.clone();
    bad_pack.bodies[0].pack = Some(1);
    assert_eq!(
        decode(&bad_pack.encode()),
        Err(invalid("body pack index out of range"))
    );
    let mut extra_archive = recipe.clone();
    extra_archive.foreign_archives.swap(0, 1);
    assert_eq!(
        decode(&extra_archive.encode()),
        Err(invalid("unordered foreign archives"))
    );

    let mut redundant = bytes.clone();
    redundant.splice(length..length + 2, [0xac, 0x82, 0x00]);
    assert_eq!(decode(&redundant), Err(invalid("invalid unsigned LEB128")));
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(
        decode(&trailing),
        Err(invalid("trailing normal form bytes"))
    );

    let mut unordered = recipe.clone();
    unordered.toolchain.swap(0, 1);
    assert_eq!(
        decode(&unordered.encode()),
        Err(invalid("unordered toolchain packages"))
    );

    let mut duplicate = recipe;
    duplicate.bodies[1].body.hash = duplicate.bodies[0].body.hash;
    assert_eq!(
        decode(&duplicate.encode()),
        Err(invalid("unordered body references"))
    );
    let budget = DecodeBudget::new(DecodeLimits {
        bytes: 0,
        members: usize::MAX,
        slots: usize::MAX,
        depth: usize::MAX,
        deadline: None,
    });
    assert!(matches!(
        Recipe::decode(&bytes, &budget.debit()),
        Err(DecodeError::Limit(DecodeLimit::Bytes { limit: 0, .. }))
    ));
}
