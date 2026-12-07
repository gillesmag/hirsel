use super::*;

#[test]
fn decoded_bytes_bound_held_memory_not_hashing_work() {
    // launch.md "Admission" step 3 limits the memory decoded objects hold. A closure is
    // hashed and dropped, so another wrapper of the chain costs its own rows whatever the
    // chain's depth; charging each closure walk for good costs it the chain again.
    let extra =
        |depth| decode_bytes(&wrapped_chain(65, depth)) - decode_bytes(&wrapped_chain(1, depth));
    let (shallow, deep) = (extra(64), extra(256));
    assert!(
        deep < shallow + shallow / 4,
        "64 wrappers cost {shallow} at depth 64, {deep} at 256"
    );
}

#[test]
fn row_pool_refunds_deduplicated_rows_across_many_bodies() {
    let bytes = wrapped_chain(1, 128);
    let single = decode_bytes(&bytes);
    let budget = crate::decode::DecodeBudget::new(crate::decode::DecodeLimits {
        bytes: single * 3,
        members: usize::MAX,
        slots: usize::MAX,
        depth: usize::MAX,
        deadline: None,
    });
    let held = budget.debit();
    let mut pool = RowPool::new(&held);
    let mut kept = Vec::new();
    // 40 bodies sharing the exact same 128-row type graph: without RowPool refund,
    // 40 * single >> 3 * single would trip DecodeLimit::Bytes.
    for _ in 0..40 {
        let body_debit = held.scratch();
        let decoded = decode_with_rows(&bytes, &body_debit, &mut pool).unwrap();
        kept.push(decoded.module.types);
        drop(body_debit);
    }
    assert!(pool.len() >= 128);
    assert!(
        budget.peak_bytes() <= single * 3,
        "peak {} exceeded 3x single ({})",
        budget.peak_bytes(),
        single * 3
    );
    drop(kept);
    drop(pool);
    drop(held);
    assert_eq!(budget.used_bytes(), 0, "all debits refunded on drop");
}
