//! Admission of foreign archives: their inventory, pins and decoded contents.
use super::*;
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ir::normal::EntryParameter;
use hirsel_core_ir::release_recipe::GrantBinding;

// launch.md, Admission step 7: the grant must match the checked parameter
// kind and, for Foreign, its interface.
#[test]
fn launch_grants_match_entry_capability_types() {
    let harness = Harness::new(LARGE);
    let mut fixture = Fixture::new("entry");
    let interface = "app@1/main/B";
    let body = fixture.foreign_entry(interface, "", "return");
    fixture.recipe.exports[0].address = fixture.group(&[(body, vec![])], 0);

    fixture.recipe.launch.grants = vec![GrantBinding {
        ordinal: 0,
        kind: GrantKind::Clock,
        values: vec!["Clock".into()],
        archive: None,
        policy: None,
    }];
    let mismatch = |fixture: &Fixture| {
        assert!(matches!(
            harness.admit(fixture),
            Err(AdmissionError::Binding(
                "launch grant type differs from entry parameter"
            ))
        ));
    };
    mismatch(&fixture);

    let pin = fixture.object(ObjectKind::ForeignArchive, b"\0asm\x01\0\0\0".to_vec());
    fixture.recipe.foreign_archives = vec![pin];
    fixture.recipe.launch.grants[0] = GrantBinding {
        ordinal: 0,
        kind: GrantKind::Foreign,
        values: vec!["app@1/main/A".into()],
        archive: Some(pin),
        policy: None,
    };
    mismatch(&fixture);

    fixture.recipe.launch.grants[0].values = vec![interface.into()];
    assert!(harness.admit(&fixture).is_ok());
}

#[test]
fn foreign_archive_objects_follow_grant_inventory_and_raw_pins() {
    use hirsel_core_ir::release_recipe::{
        ForeignCode, ForeignFunction, ForeignLeaf, ForeignTarget,
    };
    use sha2::{Digest, Sha256};

    let harness = Harness::new(LARGE);
    let local = tempfile::tempdir().unwrap();
    let store = CodeStore::new(local.path());
    let archive = store.put(ObjectKind::ForeignArchive, b"abc").unwrap();
    assert_eq!(
        archive.hash.to_string(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let mut fixture = Fixture::new("entry");
    let body = fixture.foreign_entry("ffi_laws@1/laws/Laws", "", "return");
    fixture.recipe.exports[0].address = fixture.group(&[(body, vec![])], 0);
    fixture.recipe.launch.grants.push(GrantBinding {
        ordinal: 0,
        kind: GrantKind::Foreign,
        values: vec!["ffi_laws@1/laws/Laws".into()],
        archive: Some(archive),
        policy: None,
    });
    let admit = |fixture: &Fixture, archive_bytes: &[u8]| {
        harness.run(limits(), &NativeSemantics, |peer| {
            for key in start(peer, fixture) {
                let bytes = if key.kind == ObjectKind::ForeignArchive {
                    archive_bytes
                } else {
                    &fixture.objects[&key]
                };
                send_object(peer, key, bytes);
            }
            peer.write_all(&[0]).unwrap();
        })
    };
    assert!(
        matches!(admit(&fixture, b"abc"), Err(AdmissionError::Missing(hash)) if hash == archive.hash)
    );

    fixture.recipe.foreign_archives.push(archive);
    assert!(
        matches!(admit(&fixture, b"abd"), Err(AdmissionError::Hash(hash)) if hash == archive.hash)
    );
    assert!(admit(&fixture, b"abc").is_ok());

    let mut unbound = Fixture::leaf();
    unbound.recipe.foreign_archives.push(archive);
    assert!(
        matches!(admit(&unbound, b"abc"), Err(AdmissionError::Extra(hash)) if hash == archive.hash)
    );

    // The address binds the full table even when the selected archive is unchanged.
    let grant = GrantBinding {
        ordinal: 0,
        kind: GrantKind::Foreign,
        values: vec!["app@1/main/I".into()],
        archive: Some(archive),
        policy: None,
    };
    let header = "(core@1/core/Foreign[app@1/main/I])->()";
    let definition = DefPath::from_full("app@1/native/f").unwrap();
    let leaf = ForeignLeaf {
        module: DefPath::from_full("app@1/native").unwrap(),
        symbols: "hfl_".into(),
        code: ForeignCode::Native {
            thread: hirsel_core_ids::ForeignThread::Any,
            targets: vec![ForeignTarget {
                target: TARGET.into(),
                archive,
                system: vec!["vulkan".into()],
            }],
        },
        functions: vec![ForeignFunction {
            identity: Identity::plain(definition),
            header: header.into(),
        }],
    };
    // FFI-9 hand-encoded archive-set digest input: thread byte (0 = Any), target text,
    // 32-byte pin, byte length (3), system library count (1) and name ("vulkan").
    let foreign_address = |system: &[u8]| {
        let mut table = b"\x00\x18x86_64-unknown-linux-gnu".to_vec();
        table.extend_from_slice(&archive.hash.0);
        table.push(3);
        table.extend_from_slice(system);
        let mut frame =
            b"\x0eapp@1/native/f\0\0\x27(core@1/core/Foreign[app@1/main/I])->()\x05hfl_f".to_vec();
        frame.extend_from_slice(&Sha256::digest(table));
        ContentHash::of_parts("hirsel.code-foreign.v1", [frame.as_slice()])
    };
    let address = foreign_address(b"\x01\x06vulkan");

    fixture.recipe.launch.grants = vec![grant.clone()];
    fixture.recipe.foreign_modules.push(leaf.clone());
    assert!(matches!(admit(&fixture, b"abc"), Err(AdmissionError::Extra(hash)) if hash == address));

    let mut fixture = Fixture::new("entry");
    fixture.recipe.launch.grants.push(grant);
    fixture.recipe.foreign_modules.push(leaf.clone());
    fixture.recipe.foreign_archives.push(archive);
    let externs = "inst n1 = app@1/native/f [] []\nfn f1 = n1 g0 extern\n";
    let body = fixture.foreign_entry("app@1/main/I", externs, "call f1 g0 (v0)\nreturn");
    fixture.recipe.exports[0].address =
        fixture.group(&[(body, vec![Binding::External(address)])], 0);
    // Both the system-library refusal and the archive audit precede object transfer.
    let refuse_before_transfer = |fixture: &Fixture, expected: &str| {
        thread::scope(|scope| {
            let host = scope.spawn(|| {
                let mut connection = ControlConnection::accept(&harness.control).unwrap();
                let limits = limits();
                let admitted = harness.store.admit_for_runtime(
                    COMPILER,
                    &mut connection,
                    &limits,
                    deadline(&limits).unwrap(),
                    &NativeSemantics,
                    false,
                    None,
                    None,
                    None,
                    None,
                    &Verdicts::default(),
                );
                assert!(
                    matches!(admitted, Err(AdmissionError::Refused(reason))
                if reason == expected),
                    "expected {expected}"
                );
            });
            let mut peer = UnixStream::connect(harness.root.path().join("control")).unwrap();
            let bytes = fixture.recipe.encode();
            request(&mut peer, Recipe::hash(&bytes), &bytes);
            assert!(read_need(&mut peer).is_none());
            host.join().unwrap();
        })
    };
    refuse_before_transfer(
        &fixture,
        "FFI-3: Linux Place reaches native code that declares system library vulkan",
    );
    let mut unreviewed = Fixture::new("entry");
    unreviewed.recipe.launch.grants = fixture.recipe.launch.grants.clone();
    unreviewed.recipe.foreign_archives = vec![archive];
    let mut leaf_without_system = leaf.clone();
    let ForeignCode::Native { targets, .. } = &mut leaf_without_system.code else {
        unreachable!()
    };
    targets[0].system.clear();
    unreviewed.recipe.foreign_modules.push(leaf_without_system);
    let body = unreviewed.foreign_entry("app@1/main/I", externs, "call f1 g0 (v0)\nreturn");
    unreviewed.recipe.exports[0].address = unreviewed.group(
        &[(body, vec![Binding::External(foreign_address(b"\0"))])],
        0,
    );
    refuse_before_transfer(
        &unreviewed,
        &format!(
            "FFI-3: P3 refuses native archive sha256 {} for {TARGET}: no qualified late-load closure audit",
            archive.hash
        ),
    );
    let error = failure(admit(&fixture, b"abc")).to_string();
    assert!(error.ends_with("is not an indexed ar archive"), "{error}");
    let mut with_replay = Fixture {
        recipe: fixture.recipe.clone(),
        objects: fixture.objects.clone(),
    };
    with_replay.add_factory(
        hirsel_core_ir::release_recipe::Role::Replay,
        super::fixture_body::replay_declaration(),
        false,
    );
    assert!(matches!(
        admit(&with_replay, b"abc"),
        Err(AdmissionError::Binding(
            "member does not fit its export role"
        ))
    ));

    // An exact FFI-9 address and matching identity cannot substitute for the
    // slot's machine signature. A recipe may otherwise make the shared bridge
    // return through a different register class than its caller expects.
    let mut wrong_abi = Fixture::new("entry");
    wrong_abi.recipe.launch.grants = fixture.recipe.launch.grants.clone();
    wrong_abi.recipe.foreign_modules.push(leaf);
    wrong_abi.recipe.foreign_archives.push(archive);
    let body = wrong_abi.foreign_entry(
        "app@1/main/I",
        "sig g1 = (u64) -> (f64)\ninst n1 = app@1/native/f [] []\nfn f1 = n1 g1 extern\n",
        "v1: f64 = call f1 g1 (v0)\nreturn",
    );
    wrong_abi.recipe.exports[0].address =
        wrong_abi.group(&[(body, vec![Binding::External(address)])], 0);
    assert!(matches!(
        admit(&wrong_abi, b"abc"),
        Err(AdmissionError::Binding(
            "slot signature differs from its bound foreign header"
        ))
    ));

    // Changing only a row's system list changes the FFI-9 address.
    let mut no_system = Fixture {
        recipe: fixture.recipe.clone(),
        objects: fixture.objects.clone(),
    };
    let ForeignCode::Native { targets, .. } = &mut no_system.recipe.foreign_modules[0].code else {
        unreachable!()
    };
    targets[0].system.clear();
    assert!(
        matches!(admit(&no_system, b"abc"), Err(AdmissionError::Missing(hash)) if hash == address)
    );

    let ForeignCode::Native { targets, .. } = &mut fixture.recipe.foreign_modules[0].code else {
        unreachable!()
    };
    targets.insert(
        0,
        ForeignTarget {
            target: "aarch64-unknown-linux-gnu".into(),
            archive: ObjectRef {
                hash: ContentHash(Sha256::digest(b"").into()),
                len: 0,
            },
            system: Vec::new(),
        },
    );
    assert!(
        matches!(admit(&fixture, b"abc"), Err(AdmissionError::Missing(hash)) if hash == address)
    );
}

// launch.md "Admission" step 3 bounds the memory decoded objects hold, and a
// sealed archive holds its index and the members' symbols and ABI text.
#[test]
fn foreign_archive_contents_count_against_decoded_bytes() {
    use hirsel_core_ir::address::foreign_address;
    use hirsel_core_ir::release_recipe::{
        ForeignCode, ForeignFunction, ForeignLeaf, ForeignTarget,
    };
    use object::write::{Object, StandardSection, Symbol, SymbolSection};
    use object::{
        Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope,
    };
    use sha2::{Digest, Sha256};

    // One member defining hfl_f, whose ABI text is its line and a long comment.
    const ABI_BYTES: usize = 1 << 18;
    let mut abi = b"hfl_f stack () -> ()\n".to_vec();
    abi.resize(ABI_BYTES - 1, b'#');
    abi.push(b'\n');
    let mut elf = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let text = elf.section_id(StandardSection::Text);
    let at = elf.append_section_data(text, &[0xc3], 1);
    elf.add_symbol(Symbol {
        name: b"hfl_f".to_vec(),
        value: at,
        size: 1,
        kind: SymbolKind::Text,
        scope: SymbolScope::Dynamic,
        weak: false,
        section: SymbolSection::Section(text),
        flags: SymbolFlags::None,
    });
    elf.add_section(vec![], b".note.GNU-stack".to_vec(), SectionKind::Note);
    let section = elf.add_section(vec![], b".hirsel_abi".to_vec(), SectionKind::ReadOnlyData);
    elf.append_section_data(section, &abi, 1);
    let mut member = elf.write().unwrap();
    // A GNU archive: its symbol index names the one member header.
    let header = |name: &str, size: usize| {
        format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{size:<10}`\n", 0, 0, 0, 0)
    };
    let index_len = 4 + 4 + b"hfl_f\0".len();
    let member_at = (8 + 60 + index_len) as u32;
    let mut archive = b"!<arch>\n".to_vec();
    archive.extend_from_slice(header("/", index_len).as_bytes());
    archive.extend_from_slice(&1_u32.to_be_bytes());
    archive.extend_from_slice(&member_at.to_be_bytes());
    archive.extend_from_slice(b"hfl_f\0");
    archive.extend_from_slice(header("laws.o/", member.len()).as_bytes());
    if member.len() % 2 == 1 {
        member.push(b'\n');
    }
    archive.append(&mut member);

    let mut fixture = Fixture::new("entry");
    let archive = fixture.object(ObjectKind::ForeignArchive, archive);
    let leaf = ForeignLeaf {
        module: DefPath::from_full("app@1/native").unwrap(),
        symbols: "hfl_".into(),
        code: ForeignCode::Native {
            thread: hirsel_core_ids::ForeignThread::Any,
            targets: vec![ForeignTarget {
                target: TARGET.into(),
                archive,
                system: Vec::new(),
            }],
        },
        functions: vec![ForeignFunction {
            identity: Identity::plain(DefPath::from_full("app@1/native/f").unwrap()),
            header: "(core@1/core/Foreign[app@1/main/I])->()".into(),
        }],
    };
    let mut rows = Vec::new();
    leaf.encode_archive_set(&mut rows);
    let address = foreign_address(
        &leaf.functions[0],
        &leaf.symbols,
        ContentHash(Sha256::digest(&rows).into()),
    );
    fixture.recipe.launch.grants.push(GrantBinding {
        ordinal: 0,
        kind: GrantKind::Foreign,
        values: vec!["app@1/main/I".into()],
        archive: Some(archive),
        policy: None,
    });
    fixture.recipe.foreign_modules.push(leaf);
    fixture.recipe.foreign_archives.push(archive);
    let externs = "inst n1 = app@1/native/f [] []\nfn f1 = n1 g0 extern\n";
    let body = fixture.foreign_entry("app@1/main/I", externs, "call f1 g0 (v0)\nreturn");
    fixture.recipe.exports[0].address =
        fixture.group(&[(body, vec![Binding::External(address)])], 0);

    let harness = Harness::new(LARGE);
    let admit = |decoded_bytes| {
        let limits = AdmissionLimits {
            decoded_bytes,
            ..limits()
        };
        harness
            .run(limits, &NativeSemantics, |peer| fixture.send(peer))
            .map(drop)
    };
    admit(LARGE as usize).unwrap();
    // The ABI text alone is more than the budget holds.
    assert!(matches!(
        admit(ABI_BYTES - 1),
        Err(AdmissionError::Limit(Limit::DecodeBytes, _))
    ));
}
