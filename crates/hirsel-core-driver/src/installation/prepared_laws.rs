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
    let mut record = PreparedLibrary::new(
        hirsel_compiler_id::IDENTITY.0,
        ContentHash::of_bytes(b"checked image"),
        TARGET,
    );
    record.verify_body(&fixture.objects[&key]).unwrap();
    let digest = record.publish(prefix.path()).unwrap();
    let mut registration = Registration::default();
    registration.prepared.insert(TARGET.to_owned(), digest);
    registration.write(prefix.path()).unwrap();
    let installed = Installed::at(prefix.path()).unwrap().unwrap();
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
    fixture.recipe.prepared[0].0[0] ^= 1;
    assert!(matches!(
        admit(&fixture.recipe),
        Err(AdmissionError::Binding("prepared library digest"))
    ));
    fixture.recipe.prepared[0] = digest;
    fixture.recipe.bodies[0].body.hash.0[0] ^= 1;
    assert!(matches!(
        admit(&fixture.recipe),
        Err(AdmissionError::Binding("unused prepared library"))
    ));
}
