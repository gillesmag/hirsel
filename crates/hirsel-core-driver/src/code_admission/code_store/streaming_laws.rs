use super::*;
use std::fmt::Write as _;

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
            fixture.recipe.exports[0].identity =
                hirsel_core_ir::normal::decode(&encoded.bytes, &Debit::unlimited())
                    .unwrap()
                    .identity(FuncId(0), &Debit::unlimited())
                    .unwrap();
            fixture.recipe.exports[0].signature =
                hirsel_core_ir::normal::decode(&encoded.bytes, &Debit::unlimited())
                    .unwrap()
                    .signature(FuncId(0), &Debit::unlimited())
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
        let pair = BodyRef {
            body: body_ref,
            annex: annex_ref,
        };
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
