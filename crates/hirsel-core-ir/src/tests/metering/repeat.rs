//! MEM-30 element repeats: the bound a loop head compares against and the
//! precharge that pays for every element it stores.

use super::*;

#[test]
pub(in crate::tests) fn metering_checks_the_bound_and_precharge_of_a_scalar_repeat() {
    let source = r#"core v1
type t0 = own "sample@1/count/Array" { items: array 513 u64 }
sig g0 = () -> () dest t0
sig g1 = (u64, u64, u64) -> ()
inst n0 = sample@1/count/fill [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t0
  addr a1 = a0 field 0 element v7 : u64
b0(v0: ptr(place t0)):
  address a0
  v1: u64 = const 4104
  v2: u64 = const 12
  v3: u64 = const 0
  call rt.work_steps g1 (v1, v2, v3)
  v4: u64 = const 0
  v5: u64 = const 513
  v6: u64 = const 1
  jump b1(v4)
b1(v7: u64):
  v8: bool = lt v7, v5
  branch v8, b2, b3
b2:
  address a1
  store a1, v3
  v9: u64 = add v7, v6
  jump b1(v9)
b3:
  return
}
"#;
    for (old, new) in [
        ("const 4104", "const 4096"),
        ("const 12", "const 13"),
        ("  call rt.work_steps g1 (v1, v2, v3)\n", ""),
        // The debit describes 513 stores, while the induction limit claims 514.
        ("const 513", "const 514"),
    ] {
        let bad = load("repeat", &source.replace(old, new));
        assert!(
            matches!(
                wf::module_with_budget(&bad, &crate::decode::DecodeBudget::fixture().debit()),
                Err(wf::Error::Invalid(_))
            ),
            "{old}"
        );
    }
    for paid in [
        source.to_owned(),
        source.replace(" = add ", " = wrapping_add "),
    ] {
        let valid = load("paid scalar repeat", &paid);
        for verify in [wf::metering_with_budget, wf::metering_strict_with_budget] {
            verify(&valid, &crate::decode::DecodeBudget::fixture().debit()).unwrap();
            let short = load(
                "underpaid scalar repeat",
                &paid.replace("const 4104", "const 4096"),
            );
            assert!(
                matches!(verify(&short, &crate::decode::DecodeBudget::fixture().debit()), Err(wf::Error::Invalid(ref why)) if why.contains("precharge"))
            );
        }
    }
}

#[test]
pub(in crate::tests) fn strict_accepts_a_byte_fill_bounded_by_the_prepaid_ssa_count() {
    let source = r#"core v1
type t0 = own "sample@1/count/Buf" { bytes: seq u8 }
sig g0 = (&mut t0, u64, u8) -> ()
sig g1 = (u64, u64, u64) -> ()
inst n0 = sample@1/count/bytes [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 deref index v6 : u8
  addr a1 = v0 field 0 seq len : u64
b0(v0: ptr(place t0), v1: u64, v2: u8):
  v3: u64 = const 0
  v4: u64 = const 12
  v5: u64 = const 1
  call rt.work_steps g1 (v1, v4, v3)
  address a1
  v9: u64 = read a1
  v10: bool = le v1, v9
  branch v10, b4, b3
b1(v6: u64):
  v7: bool = lt v6, v1
  branch v7, b2, b3
b2:
  address a0
  store a0, v2
  v8: u64 = wrapping_add v6, v5
  jump b1(v8)
b3:
  return
b4:
  jump b1(v3)
}
"#;
    let verify = |s: &str| {
        wf::metering_strict_with_budget(
            &load("byte fill", s),
            &crate::decode::DecodeBudget::fixture().debit(),
        )
    };
    verify(source).unwrap();
    assert!(matches!(
        verify(&source.replace("(v1, v4, v3)", "(v3, v4, v3)")),
        Err(wf::Error::Invalid(_))
    ));
    // A count read from memory bounds the loop only through the charge that
    // names that very read: the debit pays for whatever the read returned.
    let loaded = source
        .replace(
            "sig g0",
            "type t1 = own \"sample@1/count/Header\" { word: u64, capacity: u64 }\nsig g0",
        )
        .replace("  addr a0", "  slot s0 = t1\n  addr a0")
        .replace("b0(v0:", "  addr a2 = s0 byte v11 : u64\nb0(v0:")
        .replace(
            "  v3: u64 = const 0",
            "  live s0\n  v11: u64 = const 8\n  address a2\n  store a2, v1\n  v12: u64 = read a2\n  v3: u64 = const 0",
        )
        .replace("(v1, v4, v3)", "(v12, v4, v3)")
        .replace("le v1, v9", "le v12, v9")
        .replace("lt v6, v1", "lt v6, v12");
    let fixture = load("locally read count", &loaded);
    wf::specialized_module(&fixture).unwrap();
    wf::metering_strict_with_budget(&fixture, &crate::decode::DecodeBudget::fixture().debit())
        .unwrap();
    for (forged, why) in [
        // The same word, read again after the charge, can hold anything.
        (
            loaded
                .replace(
                    "  jump b1(v3)",
                    "  store a2, v4\n  v13: u64 = read a2\n  v14: bool = le v13, v9\n  branch v14, b5, b3\nb5:\n  jump b1(v3)",
                )
                .replace("lt v6, v12", "lt v6, v13"),
            "re-read",
        ),
        // Paying for the value stored does not pay for the value read back.
        (loaded.replace("(v12, v4, v3)", "(v1, v4, v3)"), "stored"),
    ] {
        let fixture = load(why, &forged);
        wf::specialized_module(&fixture).unwrap();
        // Admission refuses the unpaid element loop too, though its latch
        // stores and so leaves the scalar cycle rule.
        for verify in [wf::metering_with_budget, wf::metering_strict_with_budget] {
            assert!(
                matches!(verify(&fixture, &crate::decode::DecodeBudget::fixture().debit()), Err(wf::Error::Invalid(ref e)) if e.contains("precharge")),
                "{why}"
            );
        }
    }
}

#[test]
pub(in crate::tests) fn aggregate_repeat_pays_for_the_logical_size_of_each_copied_element() {
    let source = r#"core v1
type t0 = own "sample@1/count/Pair" { x: u64, y: u64 }
type t1 = own "sample@1/count/Pairs" { items: array 513 t0 }
sig g0 = (borrow mut(place t1), borrow mut(place t0)) -> ()
sig g1 = (u64, u64, u64) -> ()
inst n0 = sample@1/count/fill [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t1
  addr a1 = a0 field 0 element v7 : t0
  addr a2 = v1 : t0
b0(v0: ptr(place t1), v1: ptr(place t0)):
  address a0
  v2: u64 = const 8208
  v3: u64 = const 12
  v4: u64 = const 0
  call rt.work_steps g1 (v2, v3, v4)
  v5: u64 = const 513
  v6: u64 = const 1
  jump b1(v4)
b1(v7: u64):
  v8: bool = lt v7, v5
  branch v8, b2, b3
b2:
  address a1
  address a2
  v9: u64 = held_size t0
  copy a1, a2, whole
  v10: u64 = wrapping_add v7, v6
  jump b1(v10)
b3:
  return
}
"#;
    let strict = |s: &str| {
        let module = load("aggregate repeat", s);
        wf::specialized_module(&module).unwrap();
        wf::metering_strict_with_budget(&module, &crate::decode::DecodeBudget::fixture().debit())
    };
    strict(source).unwrap();
    // 513 pairs of 16 logical bytes; one element short of the debit.
    assert!(matches!(
        strict(&source.replace("8208", "8192")),
        Err(wf::Error::Invalid(_))
    ));
}

#[test]
pub(in crate::tests) fn a_dynamic_fill_is_paid_by_a_saturating_charge_on_its_count() {
    let source = r#"core v1
type t0 = own "sample@1/count/Pair" { x: u64, y: u64 }
type t1 = own "sample@1/count/Pairs" { items: seq t0 }
sig g0 = (&mut t1, borrow mut(place t0), u64) -> ()
sig g1 = (u64, u64, u64) -> ()
inst n0 = sample@1/count/fill [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 deref index v8 : t0
  addr a1 = v1 : t0
  addr a2 = v0 field 0 seq len : u64
b0(v0: ptr(place t1), v1: ptr(place t0), v2: u64):
  v3: u64 = const 16
  v4: u64 = saturating_mul v2, v3
  v5: u64 = const 12
  v6: u64 = const 0
  call rt.work_steps g1 (v4, v5, v6)
  v7: u64 = const 1
  address a2
  v12: u64 = read a2
  v13: bool = le v2, v12
  branch v13, b4, b3
b1(v8: u64):
  v9: bool = lt v8, v2
  branch v9, b2, b3
b2:
  address a0
  address a1
  v10: u64 = held_size t0
  copy a0, a1, whole
  v11: u64 = wrapping_add v8, v7
  jump b1(v11)
b3:
  return
b4:
  jump b1(v6)
}
"#;
    let strict = |s: &str| {
        let module = load("dynamic fill", s);
        wf::specialized_module(&module).unwrap();
        wf::metering_strict_with_budget(&module, &crate::decode::DecodeBudget::fixture().debit())
    };
    strict(source).unwrap();
    for forged in [
        // 2^60 pairs wrap a 16-byte product to a zero charge.
        source.replace("saturating_mul v2, v3", "wrapping_mul v2, v3"),
        // A charge for 16 bytes per element does not pay for 32-byte elements.
        source.replace("{ x: u64, y: u64 }", "{ x: u64, y: u64, z: u64, w: u64 }"),
    ] {
        assert!(matches!(strict(&forged), Err(wf::Error::Invalid(_))));
    }
}

#[test]
pub(in crate::tests) fn a_checked_end_bounds_a_fill_paid_for_its_count() {
    // `list.fill_slice`: the bounds check's checked `at + count` is the loop
    // bound, defined above the charge on the chain the charge and loop share.
    let source = r#"core v1
type t0 = own "sample@1/count/Words" { items: seq u64 }
sig g0 = (&mut t0, u64, u64) -> ()
sig g1 = (u64, u64, u64) -> ()
inst n0 = sample@1/count/fill [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 deref index v14 : u64
  addr a1 = v0 field 0 seq len : u64
b0(v0: ptr(place t0), v1: u64, v2: u64):
  address a1
  v3: u64 = read a1
  v4: u64, v5: bool = checked_add v1, v2
  v6: bool = not v5
  v7: bool = le v4, v3
  v8: bool = bitand v6, v7
  branch v8, b1, b4
b1:
  v9: u64 = const 8
  v10: u64 = saturating_mul v2, v9
  v11: u64 = const 12
  v12: u64 = const 0
  call rt.work_steps g1 (v10, v11, v12)
  v13: u64 = const 1
  jump b2(v1)
b2(v14: u64):
  v15: bool = lt v14, v4
  branch v15, b3, b4
b3:
  address a0
  store a0, v12
  v16: u64 = wrapping_add v14, v13
  jump b2(v16)
b4:
  return
}
"#;
    // A literal start, as `fill_slice` from zero lowers.
    let zero = source
        .replace("  v4: u64, v5", "  v17: u64 = const 0\n  v4: u64, v5")
        .replace("checked_add v1, v2", "checked_add v17, v2")
        .replace("jump b2(v1)", "jump b2(v17)");
    for (why, paid) in [("variable start", source.to_owned()), ("zero start", zero)] {
        let module = load(why, &paid);
        wf::specialized_module(&module).unwrap();
        for verify in [wf::metering_with_budget, wf::metering_strict_with_budget] {
            verify(&module, &crate::decode::DecodeBudget::fixture().debit()).unwrap();
        }
        for (forged, how) in [
            // The charge pays for the start, not the count the end adds.
            (
                paid.replace("saturating_mul v2, v9", "saturating_mul v1, v9"),
                "start",
            ),
            (
                paid.replace("  call rt.work_steps g1 (v10, v11, v12)\n", ""),
                "uncharged",
            ),
            (paid.replace("const 8", "const 4"), "short"),
        ] {
            let module = load(how, &forged);
            for verify in [wf::metering_with_budget, wf::metering_strict_with_budget] {
                assert!(
                    matches!(verify(&module, &crate::decode::DecodeBudget::fixture().debit()), Err(wf::Error::Invalid(ref e)) if e.contains("precharge")),
                    "{why}: {how}"
                );
            }
        }
    }
}

#[test]
pub(in crate::tests) fn a_zero_sized_repeat_is_an_unpaid_cycle_until_its_instance_drops_it() {
    // A generic fill at a zero-sized element: the charge is count x 0 units and the
    // latch has no store left, so nothing pays for its count iterations.
    let source = r#"core v1
sig g0 = (u64) -> ()
sig g1 = (u64, u64, u64) -> ()
inst n0 = sample@1/count/fill [] []
fn f0 = n0 g0 {
b0(v0: u64):
  v1: u64 = const 0
  v2: u64 = saturating_mul v0, v1
  v3: u64 = const 12
  call rt.work_steps g1 (v2, v3, v1)
  v4: u64 = const 1
  jump b1(v1)
b1(v5: u64):
  v6: bool = lt v5, v0
  branch v6, b2, b3
b2:
  v7: u64 = wrapping_mul v5, v1
  v8: u64 = wrapping_add v5, v4
  jump b1(v8)
b3:
  return
}
"#;
    for verify in [wf::metering_with_budget, wf::metering_strict_with_budget] {
        let result = verify(
            &load("zero-sized repeat", source),
            &crate::decode::DecodeBudget::fixture().debit(),
        );
        assert!(
            matches!(result, Err(wf::Error::Invalid(ref why)) if why.contains("cycle")),
            "{result:?}"
        );
        // The instance resolves its zero-size guard: the loop's blocks are unreached.
        let dropped = source
            .replace("  jump b1(v1)\n", "  jump b3\n")
            .replace("  branch v6, b2, b3\n", "  unreachable\n")
            .replace("  jump b1(v8)\n", "  unreachable\n");
        verify(
            &load("dropped repeat", &dropped),
            &crate::decode::DecodeBudget::fixture().debit(),
        )
        .unwrap();
    }
}

#[test]
fn columns_fill_charges_the_same_count_at_row_size_plus_one() {
    let source = r#"core v1
type t0 = own "sample@1/count/Columns" { items: columns u64 }
sig g0 = (&mut t0, u64) -> ()
sig g1 = (u64, u64, u64) -> ()
inst n0 = sample@1/count/fill [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t0
  addr a1 = a0 deref field 0 index v10 : u64
  addr a2 = v0 seq len : u64
b0(v0: ptr(place t0), v1: u64):
  v2: u64 = const 8
  v3: u64 = const 1
  v4: u64 = saturating_add v2, v3
  v5: u64 = saturating_mul v1, v4
  v6: u64 = const 6
  v7: u64 = const 0
  call rt.work_steps g1 (v5, v6, v7)
  address a2
  v8: u64 = read a2
  v9: bool = le v1, v8
  branch v9, b1, b4
b1:
  jump b2(v7)
b2(v10: u64):
  v11: bool = lt v10, v1
  branch v11, b3, b4
b3:
  address a0
  address a1
  store a1, v7
  v12: u64 = wrapping_add v10, v3
  jump b2(v12)
b4:
  return
}
"#;
    let valid = load("columns fill", source);
    wf::module(&valid).unwrap();
    for verify in [wf::metering_with_budget, wf::metering_strict_with_budget] {
        verify(&valid, &crate::decode::DecodeBudget::fixture().debit()).unwrap();
        for (old, new) in [
            ("saturating_mul v1", "saturating_mul v3"),
            ("saturating_mul", "wrapping_mul"),
            ("v1, v4", "v1, v2"),
            ("const 6", "const 12"),
            ("(v5, v6, v7)", "(v5, v6, v3)"),
        ] {
            let forged = load("wrong column charge", &source.replace(old, new));
            assert!(
                matches!(verify(&forged, &crate::decode::DecodeBudget::fixture().debit()), Err(wf::Error::Invalid(ref why)) if why.contains("precharge")),
                "{new}"
            );
        }
    }
}
