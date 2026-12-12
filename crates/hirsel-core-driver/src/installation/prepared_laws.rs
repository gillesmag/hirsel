use super::*;
use crate::code_admission::{
    AdmissionError, NativeSemantics, ObjectKey, ObjectKind, admit_local_installed,
};
use crate::code_store::CodeStore;
use crate::test_fixtures::admission::{Fixture, TARGET, limits};
use hirsel_compiler_id::IDENTITY as COMPILER;

#[test]
fn installed_record_checks_the_selected_digest_and_body() {
    let prefix = tempfile::tempdir().unwrap();
    let mut fixture = Fixture::leaf();
    let code = CodeStore::new(prefix.path().join("code"));
    for (key, bytes) in &fixture.objects {
        code.put(key.kind, bytes).unwrap();
    }
    let body = fixture.recipe.bodies[0].body;
    let key = ObjectKey {
        kind: ObjectKind::Body,
        hash: body.hash,
    };
    let annex = ObjectKey {
        kind: ObjectKind::Annex,
        hash: fixture.recipe.bodies[0].annex.hash,
    };
    let image = ContentHash::of_bytes(b"checked image");
    let mut record = PreparedLibrary::new(COMPILER.0, image, TARGET);
    record
        .verify_unit(
            &std::sync::Arc::from(fixture.objects[&key].as_slice()),
            fixture.objects[&annex].clone(),
        )
        .unwrap();
    let digest = record.publish(prefix.path()).unwrap();
    let mut registration = Registration::default();
    registration.select(
        TARGET,
        PreparedSelection {
            directory: PathBuf::from("checked"),
            image,
            record: digest,
        },
    );
    registration.write(prefix.path()).unwrap();
    let installed = Installed::at(prefix.path()).unwrap().unwrap();
    assert_eq!(installed.prepared_digest(TARGET, image), Some(digest));
    assert_eq!(
        installed.prepared_digest(TARGET, ContentHash::of_bytes(b"other image")),
        None
    );
    // A publisher may only leave an exact installed pair out of its
    // chunks, even if a different annex names a known body.
    let library = installed
        .prepared_coverage(COMPILER, TARGET, digest)
        .unwrap();
    let pair = fixture.recipe.bodies[0];
    let mut moved = pair;
    moved.annex.hash.0[0] ^= 1;
    let mut longer = pair;
    longer.body.len += 1;
    let mut longer_annex = pair;
    longer_annex.annex.len += 1;
    let inputs = [moved, longer, longer_annex, pair];
    assert_eq!(
        library.libraries[0]
            .covered_pairs(inputs.iter())
            .collect::<Vec<_>>(),
        [body.hash],
    );
    let admit = |recipe: &hirsel_core_ir::release_recipe::Recipe| {
        let bytes = recipe.encode();
        let root = code.put(ObjectKind::Recipe, &bytes).unwrap().hash;
        let verified = admit_local_installed(
            COMPILER,
            &code,
            root,
            &limits(),
            &NativeSemantics,
            &installed,
        )?;
        assert_eq!(verified.recipe_bytes(), bytes);
        assert_eq!(verified.root(), root);
        Ok::<_, AdmissionError>(())
    };
    fixture.recipe.prepared = vec![digest];
    admit(&fixture.recipe).unwrap();
    let group = ObjectKey {
        kind: ObjectKind::Group,
        hash: fixture.recipe.groups[0].hash,
    };
    crate::code_admission::code_store::assert_installed_delta(
        &fixture,
        &installed,
        &[key, group, annex],
    );
    fixture.recipe.prepared[0].0[0] ^= 1;
    assert!(matches!(
        admit(&fixture.recipe),
        Err(AdmissionError::Binding("prepared library digest"))
    ));
    fixture.recipe.prepared[0] = digest;
    let budget = hirsel_core_ir::decode::DecodeBudget::new(hirsel_core_ir::decode::DecodeLimits {
        bytes: 63,
        members: usize::MAX,
        slots: usize::MAX,
        depth: usize::MAX,
        deadline: None,
    });
    assert!(matches!(
        installed.prepared_objects(COMPILER, TARGET, digest, &budget.debit()),
        Err(AdmissionError::Limit(
            crate::code_admission::Limit::DecodeBytes,
            _
        ))
    ));
    fixture.recipe.bodies[0].body.hash.0[0] ^= 1;
    assert!(matches!(
        admit(&fixture.recipe),
        Err(AdmissionError::Binding("unused prepared library"))
    ));
    fixture.recipe.bodies[0].body = body;
    let path = prefix
        .path()
        .join("core-packages/prepared")
        .join(digest.to_string());
    std::fs::remove_file(&path).unwrap();
    fixture.recipe.prepared[0].0[0] ^= 1;
    assert!(matches!(
        admit(&fixture.recipe),
        Err(AdmissionError::Binding("prepared library digest"))
    ));
    fixture.recipe.prepared[0] = digest;
    let mut damaged = digest.0.to_vec();
    damaged.resize(132, 0);
    std::fs::write(path, damaged).unwrap();
    assert!(matches!(
        admit(&fixture.recipe),
        Err(AdmissionError::Binding("prepared library digest"))
    ));
}

#[test]
fn installed_group_refuses_rebinding_even_when_all_bodies_are_installed() {
    use hirsel_core_ir::address::Binding;

    let dir = tempfile::tempdir().unwrap();
    let mut fixture = Fixture::new("f");
    let uses = |name: &str| format!("inst n1 = app@1/main/{name} [] []\nfn f1 = n1 g0 extern\n");
    let f = fixture.body("f", "()", &uses("g"), "step\ncall f1 g0 ()\nreturn");
    let h = fixture.body("h", "()", "", "return");
    let leaf = fixture.group(&[(h, vec![])], 0);
    let second = "inst n2 = app@1/main/h [] []\nfn f2 = n2 g0 extern\n";
    let g = fixture.body(
        "g",
        "()",
        &(uses("f") + second),
        "step\ncall f1 g0 ()\ncall f2 g0 ()\nreturn",
    );
    fixture.recipe.exports[0].address = fixture.group(
        &[
            (f, vec![Binding::Internal(1)]),
            (g, vec![Binding::Internal(0), Binding::External(leaf)]),
        ],
        0,
    );
    let image = ContentHash::of_bytes(b"checked mutually recursive definitions");
    let mut library = PreparedLibrary::new(COMPILER.0, image, TARGET);
    let mut imported = Vec::new();
    for pair in &fixture.recipe.bodies {
        let body = ObjectKey {
            kind: ObjectKind::Body,
            hash: pair.body.hash,
        };
        let annex = ObjectKey {
            kind: ObjectKind::Annex,
            hash: pair.annex.hash,
        };
        library
            .verify_unit(
                &std::sync::Arc::from(fixture.objects[&body].as_slice()),
                fixture.objects[&annex].clone(),
            )
            .unwrap();
        imported.extend([body, annex]);
    }
    let digest = library.publish(dir.path()).unwrap();
    let mut registration = Registration::default();
    registration.select(
        TARGET,
        PreparedSelection {
            directory: PathBuf::from("checked"),
            image,
            record: digest,
        },
    );
    registration.write(dir.path()).unwrap();
    let installed = Installed::at(dir.path()).unwrap().unwrap();
    fixture.recipe.prepared.push(digest);
    imported.extend(fixture.recipe.groups.iter().map(|row| ObjectKey {
        kind: ObjectKind::Group,
        hash: row.hash,
    }));
    crate::code_admission::code_store::assert_installed_delta(&fixture, &installed, &imported);

    let code = CodeStore::new(dir.path().join("sender"));
    for (key, bytes) in &fixture.objects {
        code.put(key.kind, bytes).unwrap();
    }
    let mut substituted = fixture.recipe.clone();
    substituted
        .bodies
        .iter_mut()
        .find(|pair| pair.body.hash == f.body.hash)
        .unwrap()
        .annex = h.annex;
    let forged = code
        .put(ObjectKind::Recipe, &substituted.encode())
        .unwrap()
        .hash;
    assert!(matches!(
        admit_local_installed(
            COMPILER,
            &code,
            forged,
            &limits(),
            &NativeSemantics,
            &installed,
        ),
        Err(AdmissionError::Malformed("annex does not match body"))
    ));
    let root = code
        .put(ObjectKind::Recipe, &fixture.recipe.encode())
        .unwrap()
        .hash;
    let denied = crate::code_admission::code_store::TestSemantics {
        version: 0,
        disabled: Some(crate::code_admission::EngineTag::Terminator(
            hirsel_core_ir::normal::terminator_tag(&hirsel_core_ir::Terminator::Return(
                hirsel_core_ir::PoolRange::EMPTY,
            )),
        )),
    };
    assert!(matches!(
        admit_local_installed(COMPILER, &code, root, &limits(), &denied, &installed),
        Err(AdmissionError::Unsupported("engine operation tag"))
    ));
    let mut missing = fixture.recipe.clone();
    let child = missing
        .groups
        .iter()
        .position(|g| hirsel_core_ir::address::Group::member_address(g.hash, 0) == leaf)
        .unwrap();
    let omitted = missing.groups.remove(child);
    let root = code
        .put(ObjectKind::Recipe, &missing.encode())
        .unwrap()
        .hash;
    assert!(
        matches!(admit_local_installed(COMPILER, &code, root, &limits(), &NativeSemantics, &installed), Err(AdmissionError::Missing(h)) if h == omitted.hash)
    );

    fixture
        .recipe
        .groups
        .retain(|g| hirsel_core_ir::address::Group::member_address(g.hash, 0) == leaf);
    fixture.recipe.exports[0].address = fixture.group(
        &[
            (f, vec![Binding::Internal(0)]),
            (g, vec![Binding::Internal(0), Binding::External(leaf)]),
        ],
        0,
    );
    for (key, bytes) in &fixture.objects {
        if key.kind == ObjectKind::Group {
            code.put(key.kind, bytes).unwrap();
        }
    }
    let root = code
        .put(ObjectKind::Recipe, &fixture.recipe.encode())
        .unwrap()
        .hash;
    assert!(matches!(
        admit_local_installed(
            COMPILER,
            &code,
            root,
            &limits(),
            &NativeSemantics,
            &installed,
        ),
        Err(AdmissionError::Binding(
            "slot identity differs from its bound member"
        ))
    ));
}

#[test]
fn multiple_prepared_libraries_cover_disjoint_packages_and_refuse_unused_or_tampered() {
    use hirsel_core_ir::address::Binding;

    let prefix = tempfile::tempdir().unwrap();
    let mut fixture = Fixture::new("entry");
    let helper = fixture.body("helper", "()", "", "return");
    let helper_addr = fixture.group(&[(helper, vec![])], 0);
    let entry = fixture.body(
        "entry",
        "()",
        "inst n1 = app@1/main/helper [] []\nfn f1 = n1 g0 extern\n",
        "step\ncall f1 g0 ()\nreturn",
    );
    fixture.recipe.exports[0].address =
        fixture.group(&[(entry, vec![Binding::External(helper_addr)])], 0);

    // Extra unrelated body for a 3rd prepared library that covers nothing in this recipe.
    let mut unused_fixture = Fixture::new("unused");
    let unused_body = unused_fixture.body("unused", "()", "", "return");

    let publish_one = |label: &[u8], f: &Fixture, pair: hirsel_core_ir::release_recipe::BodyRef| {
        let image = ContentHash::of_bytes(label);
        let mut record = PreparedLibrary::new(COMPILER.0, image, TARGET);
        let body_key = ObjectKey {
            kind: ObjectKind::Body,
            hash: pair.body.hash,
        };
        let annex_key = ObjectKey {
            kind: ObjectKind::Annex,
            hash: pair.annex.hash,
        };
        record
            .verify_unit(
                &std::sync::Arc::from(f.objects[&body_key].as_slice()),
                f.objects[&annex_key].clone(),
            )
            .unwrap();
        let digest = record.publish(prefix.path()).unwrap();
        (image, digest)
    };

    let (img_entry, dig_entry) = publish_one(b"pkg-entry", &fixture, entry);
    let (img_helper, dig_helper) = publish_one(b"pkg-helper", &fixture, helper);
    let (img_unused, dig_unused) = publish_one(b"pkg-unused", &unused_fixture, unused_body);

    let mut registration = Registration::default();
    for (dir, image, record) in [
        ("pkg_entry", img_entry, dig_entry),
        ("pkg_helper", img_helper, dig_helper),
        ("pkg_unused", img_unused, dig_unused),
    ] {
        registration.select(
            TARGET,
            PreparedSelection {
                directory: PathBuf::from(dir),
                image,
                record,
            },
        );
    }
    registration.write(prefix.path()).unwrap();
    let installed = Installed::at(prefix.path()).unwrap().unwrap();
    assert_eq!(installed.prepared_digests(TARGET).len(), 3);

    let code = CodeStore::new(prefix.path().join("code"));
    for (key, bytes) in &fixture.objects {
        code.put(key.kind, bytes).unwrap();
    }

    let mut prepared = vec![dig_entry, dig_helper];
    prepared.sort_unstable();
    fixture.recipe.prepared = prepared.clone();

    let admit = |recipe: &hirsel_core_ir::release_recipe::Recipe| {
        let bytes = recipe.encode();
        let root = code.put(ObjectKind::Recipe, &bytes).unwrap().hash;
        admit_local_installed(
            COMPILER,
            &code,
            root,
            &limits(),
            &NativeSemantics,
            &installed,
        )
        .map(|_| ())
    };
    admit(&fixture.recipe).expect("two disjoint prepared libraries admit together");

    // Socket Need must omit bodies and annexes from BOTH prepared libraries.
    let mut covered: Vec<ObjectKey> = fixture
        .recipe
        .bodies
        .iter()
        .flat_map(|pair| {
            [
                ObjectKey {
                    kind: ObjectKind::Body,
                    hash: pair.body.hash,
                },
                ObjectKey {
                    kind: ObjectKind::Annex,
                    hash: pair.annex.hash,
                },
            ]
        })
        .collect();
    covered.extend(
        fixture
            .recipe
            .groups
            .iter()
            .filter(|g| hirsel_core_ir::address::Group::member_address(g.hash, 0) == helper_addr)
            .map(|g| ObjectKey {
                kind: ObjectKind::Group,
                hash: g.hash,
            }),
    );
    crate::code_admission::code_store::assert_installed_delta(&fixture, &installed, &covered);

    // Listing an unused 3rd prepared library is refused.
    let mut with_unused = fixture.recipe.clone();
    with_unused.prepared.push(dig_unused);
    with_unused.prepared.sort_unstable();
    assert!(matches!(
        admit(&with_unused),
        Err(AdmissionError::Binding("unused prepared library"))
    ));

    // Tampering one library's digest is refused.
    let mut bad_digest = fixture.recipe.clone();
    bad_digest.prepared[1].0[0] ^= 1;
    bad_digest.prepared.sort_unstable();
    assert!(matches!(
        admit(&bad_digest),
        Err(AdmissionError::Binding("prepared library digest"))
    ));

    // Tampering one library's on-disk record is refused.
    let helper_record = prefix
        .path()
        .join("core-packages/prepared")
        .join(dig_helper.to_string());
    let mut damaged = dig_helper.0.to_vec();
    damaged.resize(132, 0);
    std::fs::remove_file(&helper_record).unwrap();
    std::fs::write(&helper_record, damaged).unwrap();
    assert!(matches!(
        admit(&fixture.recipe),
        Err(AdmissionError::Binding("prepared library digest"))
    ));
}

#[test]
fn prepared_selection_matches_sources_without_shipping_the_check_store() {
    use crate::{Driver, Store, tests::library_request};
    let prefix = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let source = "pub fn answer() -> u64 { 42 }\n";
    let mut driver = Driver::new(COMPILER);
    let (_, image) = driver
        .produce_image(
            library_request(source, scratch.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    let image = image.unwrap();
    let identity = image.identity;
    let declarations = image.directory().unwrap().declarations;
    assert!(image.store.get(declarations).unwrap().is_some());
    let path = prefix.path().join("inputs");
    image.publish_prepared_inputs(&path).unwrap();
    drop((image, scratch));
    assert!(
        Store::image(&path)
            .unwrap()
            .get(declarations)
            .unwrap()
            .is_none()
    );
    let mut registration = Registration::default();
    registration.select(
        TARGET,
        PreparedSelection {
            directory: "inputs".into(),
            image: identity,
            record: ContentHash::of_bytes(b"prepared"),
        },
    );
    registration.write(prefix.path()).unwrap();
    let install = Installed::at(prefix.path()).unwrap().unwrap();
    for (text, expected) in [
        (source, Some(identity)),
        ("pub fn answer() -> u64 { 43 }\n", None),
    ] {
        let mut request = library_request(text, prefix.path());
        request.capture_sources().unwrap();
        driver
            .select_prepared_library(&install, TARGET, &mut request)
            .unwrap();
        assert_eq!(driver.take_prepared_library(None), expected);
    }
    std::fs::remove_dir_all(path).unwrap();
    let mut request = library_request(source, prefix.path());
    assert!(
        driver
            .select_prepared_library(&install, TARGET, &mut request)
            .is_err()
    );
}
