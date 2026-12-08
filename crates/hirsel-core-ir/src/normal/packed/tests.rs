use super::*;
use crate::decode::{DecodeBudget, DecodeLimit, DecodeLimits};
use std::fmt::Write as _;

#[test]
fn unpack_refuses_repeated_pool_rows_before_allocating_output() {
    const REPEATS: usize = 256;
    const CAP: usize = 128;
    // A signature has four one-byte tags/counts plus three bytes per pointer parameter.
    // An instance has five one-byte counts, an 11-byte path and a 64-byte dictionary.
    for (sig_count, inst_count, row_bytes) in [(REPEATS, 0, 100), (0, REPEATS, 80)] {
        let pack = PackedClosure {
            types: vec![],
            signatures: vec![Signature::new(
                vec![Param::Value(Ty::Ptr(PtRef(0))); 32],
                vec![],
                None,
            )],
            pointees: vec![Pointee::Token(TokenKind::Env)],
            instances: vec![(
                InstanceKey {
                    definition: DefPath::core("main"),
                    arguments: vec![],
                    dictionaries: vec!["x".repeat(64)],
                },
                vec![],
            )],
            bodies: vec![PackedBody {
                hash: ContentHash::default(),
                type_indices: vec![],
                type_hooks: vec![],
                sig_indices: vec![0; sig_count],
                pointee_indices: vec![0],
                inst_indices: vec![0; inst_count],
                statics_bytes: vec![0],
                functions_bytes: vec![0],
                annex_bytes: vec![],
            }],
        };
        let expanded_len = BODY_MAGIC.len() + 9 + REPEATS * row_bytes;
        let budget = DecodeBudget::new(DecodeLimits {
            bytes: CAP,
            members: usize::MAX,
            slots: usize::MAX,
            depth: usize::MAX,
            deadline: None,
        });
        let debit = budget.debit();
        hirsel_guard::section(true);
        let refused = pack.unpack_body(0, expanded_len as u64, &debit);
        hirsel_guard::section(false);
        assert_eq!(
            refused,
            Err(DecodeError::Limit(DecodeLimit::Bytes {
                used: expanded_len as u64,
                limit: CAP as u64,
            }))
        );
        assert_eq!(budget.used_bytes(), 0);

        let generous_budget = DecodeBudget::fixture();
        let generous = generous_budget.debit();
        assert!(
            pack.unpack_body(0, CAP as u64, &generous)
                .unwrap()
                .is_none()
        );
        assert!(
            pack.unpack_body(0, expanded_len as u64, &generous)
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn packed_closure_round_trips_cyclic_hooks_and_dedups_shared_type_graph() {
    let mut type_defs = String::from(
        "type t0 = own \"app@1/main/Node\" { next: box t0, val: u64 }\n\
         type t1 = resource \"app@1/main/Res\" drop f1 { inner: t0 }\n",
    );
    for i in 2..48 {
        writeln!(
            type_defs,
            "type t{i} = own \"app@1/main/T{i}\" {{ inner: t{} }}",
            i - 1
        )
        .unwrap();
    }
    let sources = crate::source::SourceMap::default();
    let positions = sources.positions();
    let mut builder = PackedClosureBuilder::default();
    let mut originals = Vec::new();
    let mut loose_bytes = 0usize;

    for i in 0..40 {
        let src = format!(
            "core v1\n{type_defs}\
             sig g0 = (&view t47) -> ()\n\
             sig g1 = (ptr(node t1)) -> ()\n\
             inst n0 = app@1/main/fn_{i} [t47] []\n\
             inst n1 = app@1/main/drop_res [] []\n\
             fn f0 = n0 g0 {{\nb0(v0: ptr(place t47)):\n  return\n}}\n\
             fn f1 = n1 g1 extern\n"
        );
        let module = crate::text::parse(&src).unwrap();
        let (encoded, annex) = encode_with_annex(&module, FuncId(0), &positions);
        let annex_bytes = annex.encode();
        let hash = encoded.hash();
        loose_bytes += encoded.bytes.len() + annex_bytes.len();
        builder
            .add_body(hash, &encoded.bytes, &annex_bytes)
            .unwrap();
        originals.push((hash, encoded.bytes, annex_bytes));
    }

    let packed_bytes = builder.encode();
    assert!(
        packed_bytes.len() * 5 < loose_bytes,
        "expected >=5x pooled reduction before zstd: packed={} loose={}",
        packed_bytes.len(),
        loose_bytes
    );

    let unpacked = PackedClosure::decode(&packed_bytes, &DecodeBudget::fixture().debit()).unwrap();
    assert_eq!(unpacked.len(), originals.len());
    assert_eq!(unpacked.types.len(), 48);
    assert_eq!(unpacked.signatures.len(), 2);

    for (hash, orig_body, orig_annex) in &originals {
        let idx = unpacked.find_body(*hash).expect("body hash indexed");
        let rebuilt = unpacked
            .unpack_body(
                idx,
                orig_body.len() as u64,
                &DecodeBudget::fixture().debit(),
            )
            .unwrap()
            .unwrap();
        assert_eq!(&rebuilt, orig_body, "HIRBODY must round-trip bit-for-bit");
        let direct = unpacked.unpack_module(idx).unwrap();
        let parsed = assembly_module(&rebuilt);
        assert_eq!(direct.types, parsed.types);
        assert_eq!(direct.signatures, parsed.signatures);
        assert_eq!(direct.instances, parsed.instances);
        assert_eq!(direct.functions.len(), parsed.functions.len());
        assert_eq!(
            ContentHash::of_parts(BODY_HASH_DOMAIN, [&rebuilt[..]]),
            *hash
        );
        assert_eq!(unpacked.annex_bytes(idx), orig_annex.as_slice());
    }

    // Tight DecodeBudget refuses packed decode cleanly.
    let tight = DecodeBudget::new(DecodeLimits {
        bytes: 16,
        members: usize::MAX,
        slots: usize::MAX,
        depth: usize::MAX,
        deadline: None,
    });
    assert!(matches!(
        PackedClosure::decode(&packed_bytes, &tight.debit()),
        Err(DecodeError::Limit(DecodeLimit::Bytes { limit: 16, .. }))
    ));

    // Trailing bytes are refused.
    let mut trailing = packed_bytes.clone();
    trailing.push(0);
    assert!(matches!(
        PackedClosure::decode(&trailing, &DecodeBudget::fixture().debit()),
        Err(DecodeError::Malformed("trailing normal form bytes"))
    ));
}
