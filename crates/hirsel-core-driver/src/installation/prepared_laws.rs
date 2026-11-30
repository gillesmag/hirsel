use super::*;
use crate::code_admission::{
    AdmissionError, NativeSemantics, ObjectKey, ObjectKind, admit_local_installed,
};
use crate::code_store::CodeStore;
use crate::test_fixtures::admission::{Fixture, TARGET, limits};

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
    let image = ContentHash::of_bytes(b"checked image");
    let mut record = PreparedLibrary::new(hirsel_compiler_id::IDENTITY.0, image, TARGET);
    record
        .verify_body(&std::sync::Arc::from(fixture.objects[&key].as_slice()))
        .unwrap();
    let digest = record.publish(prefix.path()).unwrap();
    let mut registration = Registration::default();
    registration.prepared.insert(
        TARGET.to_owned(),
        PreparedSelection {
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
        let verified = admit_local_installed(&code, root, &limits(), &NativeSemantics, &installed)?;
        assert_eq!(verified.recipe_bytes(), bytes);
        assert_eq!(verified.root(), root);
        Ok::<_, AdmissionError>(())
    };
    fixture.recipe.prepared = vec![digest];
    admit(&fixture.recipe).unwrap();
    crate::code_admission::code_store::assert_installed_delta(&fixture, &installed, key);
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
        installed.prepared_bodies(TARGET, digest, &budget.debit()),
        Err(AdmissionError::Limit(
            crate::code_admission::Limit::DecodeBytes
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
    std::fs::write(path, [0; 64]).unwrap();
    assert!(matches!(
        admit(&fixture.recipe),
        Err(AdmissionError::Binding("prepared library digest"))
    ));
}
