use super::*;

#[test]
fn float_simd_normal_form() {
    let source = "core v1
        sig g0 = (v4xf32, v4xf32) -> (f32)
        inst n0 = app@1/main/f [] []
        fn f0 = n0 g0 versioned {
        b0(v0: v4xf32, v1: v4xf32):
            v2: v4xu32 = simd eq v0, v1
            v3: v4xf32 = simd_select v2, v0, v1
            v4: v4xf32 = simd_mul_add v3, v0, v1
            v5: v4xf32 = simd_shuffle v3, v4, [7, 0, 1, 1]
            v6: f32 = simd_extract v5, 3
            return v6
        }";
    let module = checked(source);
    let encoded = encode(&module, FuncId(0));
    round_trip(&encoded);
    let tag = [52, 5, 3, 4, 4, 7, 0, 1, 1];
    let start = encoded
        .bytes
        .windows(tag.len())
        .position(|w| w == tag)
        .unwrap();
    for (at, byte) in [(0, 255), (4, 3), (5, 8)] {
        let mut invalid = encoded.bytes.clone();
        invalid[start + at] = byte;
        assert!(matches!(decode(&invalid), Err(DecodeError::Malformed(_))));
    }
    let revised = encode(&checked(&source.replace("[7, 0", "[6, 0")), FuncId(0));
    assert_ne!(encoded.hash(), revised.hash());
    let revision = |m: &Module| {
        let root = m.identity(m.functions[0].instance);
        let body = encode(m, FuncId(0)).hash();
        let addresses = crate::code_addresses([root.clone()], |_| {
            Some(crate::CodeRow {
                body,
                slots: vec![],
                values: vec![],
            })
        })
        .unwrap();
        crate::code_revision(addresses[&root])
    };
    assert_ne!(
        revision(&module),
        revision(&checked(&source.replace("[7, 0", "[6, 0")))
    );
    for (before, after) in [
        ("[7, 0, 1, 1]", "[7, 0, 1]"),
        ("[7, 0, 1, 1]", "[7, 0, 1, 1, 1]"),
        ("[7, 0, 1, 1]", "[8, 0, 1, 1]"),
        ("v5, 3", "v5, 4"),
        ("v6: f32", "v6: u32"),
        ("v6: f32 = simd_extract v5", "v6: u32 = simd_extract v2"),
        ("simd_select v2", "simd_select v0"),
        ("v2: v4xu32", "v2: v4xi32"),
        ("simd_mul_add v3", "simd_mul_add v2"),
        ("simd eq", "simd wrapping_add"),
        ("simd eq", "simd bit_and"),
        ("simd eq", "simd add"),
        ("simd eq v0, v1", "simd cast v0"),
        ("simd eq v0, v1", "simd bit_not v0"),
        ("v3, v4, [", "v3, v2, ["),
        ("v3, v4, [", "v3, v5, ["),
        ("v3, v4, [", "v3, v99, ["),
    ] {
        let bad = text::parse(&source.replace(before, after))
            .map_err(|e| e.message)
            .and_then(|m| wf::module(&m).map_err(|e| e.to_string()));
        assert!(bad.is_err(), "{before} => {after}");
    }
    let signature = |lane: &str| {
        checked(&format!(
            "core v1\n sig g0 = ({lane}) -> ({lane})\n inst n0 = app@1/main/f [] []\n fn f0 = n0 g0 versioned {{\n b0(v0: {lane}):\n return v0\n }}"
        ))
    };
    assert_ne!(
        revision(&signature("v4xf32")),
        revision(&signature("v4xu32"))
    );
    assert_ne!(
        super::super::signature(&signature("v4xf32"), FuncId(0)),
        super::super::signature(&signature("v4xu32"), FuncId(0))
    );
    // The original integer row is tag 41, result v1, wrapping_add tag 0,
    // first v0, second present v0, absent failure block.
    let integer = checked(
        "core v1\n sig g0 = (v4xu32) -> (v4xu32)\n inst n0 = app@1/main/f [] []\n fn f0 = n0 g0 versioned {\n b0(v0: v4xu32):\n v1: v4xu32 = simd wrapping_add v0, v0\n return v1\n }",
    );
    let integer = encode(&integer, FuncId(0));
    round_trip(&integer);
    assert_eq!(
        integer.bytes,
        hex(concat!(
            "484952424f4459000800",               // HIRBODY v8
            "00010100020601020600000000",         // (v4xu32) -> v4xu32, zero pointees/statics
            "010c61707040312f6d61696e2f66000000", // app@1/main/f
            "010000010101010001",                 // versioned body, b0(v0), one row
            "29010000010000",                     // v1 = wrapping_add v0, v0
            "03010100020206020600000000",         // return v1 and the local tables
        ))
    );
}

#[test]
fn packet_read_uses_the_pointed_to_place() {
    let source = "core v1
type t0 = resource \"p@0/m/R\" drop f1 { id: u64 }
type t1 = own \"p@0/m/Wrap\" { r: t0 }
sig g0 = (ptr(place t1)) -> ()
sig g1 = (ptr(node t0)) -> ()
inst n0 = p@0/m/use [] []
inst n1 = p@0/m/R [] []
fn f0 = n0 g0 versioned {
  addr a0 = v0 : t1
  addr a1 = a0 byte v3 : u8
b0(v0: ptr(place t1)):
  v3: u64 = const 0
  address a0
  address a1
  v1: ptr(place u8) = pointer a1
  drop a0 t1
  v2: v4xf32 = simd lanes v1
  return
}
fn f1 = n1 g1 extern";
    let error = wf::module(&text::parse(source).unwrap()).unwrap_err();
    assert!(
        error.contains("packet reads") && error.contains("may be dropped"),
        "{error}"
    );
}
