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
