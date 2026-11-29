use super::*;
use hirsel_core_ir::normal::EntryParameter;

const U8_ERROR_DESCRIPTION: &[u8] = &[0, 0, 0, 0, 1, 6];

impl Fixture {
    pub(super) fn body(&mut self, name: &str, params: &str, externs: &str, code: &str) -> BodyRef {
        self.body_with_entry_parameters(name, params, externs, code, vec![])
    }

    pub(super) fn body_with_entry_parameters(
        &mut self,
        name: &str,
        params: &str,
        externs: &str,
        code: &str,
        entry_parameters: Vec<EntryParameter>,
    ) -> BodyRef {
        let block_params = if params == "(u64)" { "(v0: u64)" } else { "" };
        let module = hirsel_core_ir::text::parse(&format!(
            "core v1\nsig g0 = {params} -> ()\ninst n0 = app@1/main/{name} [] []\n             fn f0 = n0 g0 {{\nb0{block_params}:\n{code}\n}}\n{externs}"
        ))
        .unwrap();
        let sources = hirsel_core_ir::source::SourceMap::default();
        let (body, mut annex) = normal::encode_with_annex(&module, FuncId(0), &sources.positions());
        if identity(name) == self.recipe.exports[0].identity {
            self.recipe.exports[0].signature = normal::signature(&module, FuncId(0));
            annex.1 = Some(entry_parameters);
            annex.2 = Some(U8_ERROR_DESCRIPTION.to_vec());
        }
        let row = BodyRef {
            body: self.object(ObjectKind::Body, body.bytes),
            annex: self.object(ObjectKind::Annex, annex.encode()),
        };
        self.recipe.bodies.push(row);
        self.recipe.bodies.sort_by_key(|row| row.body.hash);
        row
    }

    pub(super) fn add_factory(
        &mut self,
        role: hirsel_core_ir::release_recipe::Role,
        declaration: normal::ExportDeclaration,
        grants: bool,
    ) {
        let module = hirsel_core_ir::text::parse(
            r#"core v1
type t0 = own "runner@1/runner/ReplayEntry[(), ()]" { bytes: u64 }
sig g0 = () -> () dest t0
inst n0 = app@1/main/factory [] []
fn f0 = n0 g0 {
b0(v0: ptr):
  return
}
"#,
        )
        .unwrap();
        let sources = hirsel_core_ir::source::SourceMap::default();
        let (body, mut annex) = normal::encode_with_annex(&module, FuncId(0), &sources.positions());
        let signature =
            Export::signature(normal::signature(&module, FuncId(0)), Some(&declaration));
        annex.3 = Some(declaration);
        annex.1 = grants.then(Vec::new);
        let row = BodyRef {
            body: self.object(ObjectKind::Body, body.bytes),
            annex: self.object(ObjectKind::Annex, annex.encode()),
        };
        self.recipe.bodies.push(row);
        self.recipe.bodies.sort_unstable_by_key(|row| row.body.hash);
        let address = self.group(&[(row, vec![])], 0);
        self.recipe.exports.insert(
            0,
            Export {
                name: "factory".into(),
                role,
                identity: identity("factory"),
                address,
                signature,
            },
        );
        self.recipe.toolchain.push(crate::package("runner"));
    }
}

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
fn front_session_requires_toolchain_runner() {
    let harness = Harness::new(LARGE);
    let mut fixture = Fixture::new("entry");
    let entry = fixture.body(
        "entry",
        "()",
        "sig g1 = () -> (u64)",
        "v0: u64 = call rt.front_session g1 ()\nreturn",
    );
    fixture.recipe.exports[0].address = fixture.group(&[(entry, vec![])], 0);
    fixture.recipe.toolchain.push(crate::package("runner"));
    assert!(matches!(
        failure(harness.admit(&fixture)),
        AdmissionError::Binding("Front session requires the toolchain Runner")
    ));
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
        admit_local(&store, recipe.hash, &limits(), &NativeSemantics),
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
        admit_local(&store, recipe.hash, &limits(), &NativeSemantics),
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
    let old = BodyRef {
        body: fixture.object(ObjectKind::Body, old),
        annex: callee.annex,
    };
    fixture.recipe.bodies.push(old);
    let callee = fixture.group(&[(old, vec![])], 0);
    let entry = fixture.body("entry", "()", &uses("old"), "call f1 g0 ()\nreturn");
    fixture.recipe.exports[0].address =
        fixture.group(&[(entry, vec![Binding::External(callee)])], 0);
    assert!(matches!(
        failure(harness.admit(&fixture)),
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
    let restore = crate::launcher::read_recipe(&store, stored.hash, None).unwrap_err();
    assert!(matches!(
        restore.get_ref().and_then(|error| error.downcast_ref::<hirsel_core_ir::decode::DecodeError>()),
        Some(hirsel_core_ir::decode::DecodeError::Unsupported(reason)) if reason.contains("Republish")
    ));
    for (version, domain) in [
        (4, "hirsel.release-recipe.v4"),
        (5, "hirsel.release-recipe.v5"),
        (6, "hirsel.release-recipe.v6"),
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
