//! Logical admissions and the byte records of ended limits.
use super::*;

/// Moved from the body-encoding tests (D11): a logical admission grants what the
/// limit has left, so seven requested of six available returns the six.
#[test]
fn logical_admission_grants_what_is_left() {
    let before = "core v1
            sig g0 = () -> (u64)
            inst n0 = app@1/main/admit [] []
            fn f0 = n0 g0 {
            b0:
                v0: u64 = const 5
                v1: u64 = const 7
                v2: bool, v3: u64 = limit_enter v0
                branch v2, b1, b2
            b1:
                limit_exit
                v4: u64 = const 1
                return v4
            b2:
                return v3
            }
        ";
    let a = load("five", before);
    let b = load("seven", &before.replace("limit_enter v0", "limit_enter v1"));
    let run = |module, limit| eval::run(module, FuncId(0), &[], limit).outcome;
    let returned = eval::Outcome::Returned(vec![1]);
    assert_eq!(run(&a, 8), returned);
    assert_eq!(run(&b, 8), returned);
    assert_eq!(run(&a, 6), returned);
    assert_eq!(
        run(&b, 6),
        eval::Outcome::Returned(vec![6]),
        "seven requested, six available"
    );
}

#[test]
fn ended_byte_limits_release_their_records() {
    use crate::{Limit, Machine, WorldInput};
    use hirsel_guard::admission::{Owner, OwnerKind};

    let module = Module::default();
    let mut machine = Machine::new(&module, vec![], 64, &WorldInput::default());
    let meter = Owner::new(OwnerKind::Ledger);
    let measure = meter.enter();
    let mut peak = 0;
    // MEM-20: each zero-byte scope has ended with no surviving reference.
    // Only the root and the current scope need records, regardless of count.
    let root = machine.root().clone();
    for _ in 0..4096 {
        machine.admit(&root, 0).unwrap();
        let scope = Limit::new(0, Some(root.clone()), 0);
        peak = peak.max(meter.bytes());
        machine.end_limit(scope, None);
    }
    assert_eq!(root.used(), 0);
    assert_eq!(meter.bytes(), 0);
    eprintln!("peak live byte-limit record allocations: {peak} bytes");
    assert!(peak <= 1024, "limit records used {peak} bytes");

    // A live allocation pins both ended records through hand-over. Freeing the
    // block refunds exactly its surviving charge to the root.
    drop(measure);
    machine.admit(&root, 64).unwrap();
    let outer = Limit::new(64, Some(root.clone()), 0);
    machine.admit(&outer, 48).unwrap();
    let inner = Limit::new(48, Some(outer.clone()), 0);
    machine.admit(&inner, 8).unwrap();
    let block = machine.block(8, Some(inner.clone()), 8, None);
    machine.end_limit(inner, None);
    machine.end_limit(outer, None);
    assert_eq!(root.used(), 8);
    machine.free(block);
    assert_eq!(root.used(), 0);
}
