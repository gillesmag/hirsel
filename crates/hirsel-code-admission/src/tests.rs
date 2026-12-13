use crate::{
    AdmissionError, BodyVerdicts, DevFrames, NativeSemantics, ObjectKey, ObjectKind, VerifyCore,
    limits, verify_release,
};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::address::{Group, Member};
use hirsel_core_ir::normal;
use hirsel_core_ir::release_recipe::{Backend, BodyRef, Export, Launch, ObjectRef, Recipe, Serve};
use std::collections::BTreeMap;

struct MinimalRelease {
    root: ContentHash,
    recipe: Recipe,
    objects: BTreeMap<ObjectKey, Vec<u8>>,
    body_ref: ObjectRef,
}

impl MinimalRelease {
    fn build() -> Self {
        let source = "\
core v1
sig g0 = () -> ()
inst n0 = app@1/main/entry [] []
fn f0 = n0 g0 {
b0:
  return
}";
        let module = hirsel_core_ir::text::parse(source).expect("valid minimal CoreIR");
        let sources = hirsel_core_ir::source::SourceMap::default();
        let (encoded, mut annex) =
            normal::encode_with_annex(&module, hirsel_core_ir::FuncId(0), &sources.positions());
        annex.1 = Some(Vec::new());
        annex.2 = Some(
            crate::entry_show::ErrorShown {
                defs: Vec::new(),
                root: crate::entry_show::Shown::Str,
            }
            .encode(),
        );
        let body_bytes = encoded.bytes;
        let body_hash = ObjectKind::Body.hash(&body_bytes);
        let body_ref = ObjectRef {
            hash: body_hash,
            len: body_bytes.len() as u64,
        };
        let annex_bytes = annex.encode();
        let annex_hash = ObjectKind::Annex.hash(&annex_bytes);
        let annex_ref = ObjectRef {
            hash: annex_hash,
            len: annex_bytes.len() as u64,
        };

        let budget = limits::local_budget();
        let debit = budget.debit();
        let mut decoded = normal::decode(&body_bytes, &debit).expect("decode body");
        let identity = decoded
            .identity(hirsel_core_ir::FuncId(0), &debit)
            .expect("body identity");
        let abi_sig = decoded
            .signature(hirsel_core_ir::FuncId(0), &debit)
            .expect("body signature");
        let signature = Export::signature(abi_sig, annex.3.as_ref());

        let group = Group {
            members: vec![Member {
                body: body_hash,
                slots: Vec::new(),
            }],
        };
        let group_bytes = group.encode();
        let group_hash = ObjectKind::Group.hash(&group_bytes);
        let group_ref = ObjectRef {
            hash: group_hash,
            len: group_bytes.len() as u64,
        };
        let address = Group::member_address(group_hash, 0);

        let recipe = Recipe {
            exports: vec![Export::serve(identity, address, signature, Serve::Program)],
            groups: vec![group_ref],
            inline_groups: Vec::new(),
            packs: Vec::new(),
            bodies: vec![BodyRef::loose(body_ref, annex_ref)],
            sources: Vec::new(),
            values: Vec::new(),
            foreign_modules: Vec::new(),
            foreign_archives: Vec::new(),
            root_reaches_native: false,
            opaque_spawns: Vec::new(),
            toolchain: Vec::new(),
            prepared: Vec::new(),
            launch: Launch {
                backend: Backend::Llvm,
                target: "x86_64-unknown-linux-gnu".into(),
                root_limit: 1 << 20,
                n_place: 1,
                exit_status: false,
                accepts_place_links: false,
                sizing: None,
                grants: Vec::new(),
            },
        };
        let recipe_bytes = recipe.encode();
        let root = Recipe::hash(&recipe_bytes);

        let mut objects = BTreeMap::new();
        objects.insert(
            ObjectKey {
                kind: ObjectKind::Group,
                hash: group_hash,
            },
            group_bytes,
        );
        objects.insert(
            ObjectKey {
                kind: ObjectKind::Body,
                hash: body_hash,
            },
            body_bytes,
        );
        objects.insert(
            ObjectKey {
                kind: ObjectKind::Annex,
                hash: annex_hash,
            },
            annex_bytes,
        );

        Self {
            root,
            recipe,
            objects,
            body_ref,
        }
    }

    fn verify(
        &self,
        objects: &BTreeMap<ObjectKey, Vec<u8>>,
        verify_core: VerifyCore<'_>,
    ) -> Result<(), AdmissionError> {
        let budget = limits::budget(&limits::control_limits(), None);
        let held = budget.debit();
        verify_release(
            self.root,
            &self.recipe,
            objects.keys().copied(),
            &held,
            &NativeSemantics,
            verify_core,
            None,
            |kind, object, _| {
                objects
                    .get(&ObjectKey {
                        kind,
                        hash: object.hash,
                    })
                    .cloned()
                    .ok_or(AdmissionError::Missing(object.hash))
            },
            |_, _| Ok(()),
        )
        .map(|_| ())
    }
}

#[test]
fn fresh_admission_rejects_mutated_body_under_stale_digest_and_preserves_normal_hits() {
    let release = MinimalRelease::build();
    let body_key = ObjectKey {
        kind: ObjectKind::Body,
        hash: release.body_ref.hash,
    };

    // Normal-hit positive control: fresh admission and repeated runtime admission
    // with matching body bytes succeed and reuse the recorded verdict.
    release
        .verify(&release.objects, VerifyCore::Admission)
        .expect("fresh admission with matching digest must pass");
    let verdicts = BodyVerdicts::default();
    release
        .verify(&release.objects, VerifyCore::Runtime(&verdicts))
        .expect("first runtime admission must populate verdict");
    release
        .verify(&release.objects, VerifyCore::Runtime(&verdicts))
        .expect("second runtime admission with matching bytes must hit");

    // DevFrames positive normal-hit control (reread enabled).
    let mut frames = DevFrames::default();
    release
        .verify(
            &release.objects,
            VerifyCore::Dev {
                frames: &mut frames,
                reread: true,
                hold: false,
            },
        )
        .expect("first dev admission must pass");
    release
        .verify(
            &release.objects,
            VerifyCore::Dev {
                frames: &mut frames,
                reread: true,
                hold: false,
            },
        )
        .expect("second dev admission with matching bytes must hit");

    // Negative control 1: same-length mutated body bytes under the old claimed digest.
    let mut mutated_same_len = release.objects.clone();
    let bytes = mutated_same_len.get_mut(&body_key).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;

    assert!(matches!(
        release.verify(&mutated_same_len, VerifyCore::Admission),
        Err(AdmissionError::Hash(hash)) if hash == release.body_ref.hash
    ));
    assert!(matches!(
        release.verify(&mutated_same_len, VerifyCore::Runtime(&verdicts)),
        Err(AdmissionError::Hash(hash)) if hash == release.body_ref.hash
    ));
    assert!(matches!(
        release.verify(
            &mutated_same_len,
            VerifyCore::Dev {
                frames: &mut frames,
                reread: true,
                hold: false,
            }
        ),
        Err(AdmissionError::Hash(hash)) if hash == release.body_ref.hash
    ));

    // Negative control 2: length-altered mutated body bytes under the old claimed digest.
    let mut mutated_longer = release.objects.clone();
    mutated_longer.get_mut(&body_key).unwrap().push(0);
    assert!(matches!(
        release.verify(&mutated_longer, VerifyCore::Admission),
        Err(AdmissionError::Hash(hash)) if hash == release.body_ref.hash
    ));
    assert!(matches!(
        release.verify(&mutated_longer, VerifyCore::Runtime(&verdicts)),
        Err(AdmissionError::Hash(hash)) if hash == release.body_ref.hash
    ));
}
