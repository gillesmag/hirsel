use super::*;

#[test]
fn decoded_bytes_bound_held_memory_not_hashing_work() {
    let bytes = |n, depth| encode(&wrapped_chain(n, depth), FuncId(0)).bytes;
    let extra = |depth| decode_bytes(&bytes(65, depth)) - decode_bytes(&bytes(1, depth));
    let (shallow, deep) = (extra(64), extra(256));
    assert!(
        deep < shallow + shallow / 4,
        "64 wrappers cost {shallow} at depth 64, {deep} at 256"
    );
}

#[test]
fn row_pool_refunds_deduplicated_rows_across_many_bodies() {
    let bytes = encode(&wrapped_chain(1, 128), FuncId(0)).bytes;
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

#[test]
fn canonical_body_hashes_type_arguments_without_owning_their_rows() {
    for (count, depth) in [(8, 32), (32, 128)] {
        let module = wrapped_chain(count, depth);
        let row_budget = std::mem::size_of::<Shape>() + 4 * std::mem::size_of::<usize>();
        let expected: BTreeSet<_> = (depth..depth + count)
            .map(|row| {
                let closure = module.closure(TypeId(row as u32));
                assert_eq!(closure.rows.len(), depth + 1);
                assert!(std::mem::size_of_val(closure.rows.as_slice()) <= (depth + 1) * row_budget);
                closure.hash
            })
            .collect();
        crate::ir::OWNED_CLOSURE_ROWS.set(0);
        let body = encode(&module, FuncId(0));
        let owned = crate::ir::OWNED_CLOSURE_ROWS.replace(0);
        assert_eq!(owned, 0, "{count} arguments to depth {depth}");
        let decoded = decode(&body.bytes).unwrap();
        let actual: BTreeSet<_> = decoded
            .instances
            .iter()
            .enumerate()
            .filter(|(_, key)| !key.arguments.is_empty())
            .map(|(i, _)| decoded.identity(InstanceId(i as u32)).closures[0])
            .collect();
        assert_eq!(expected.len(), count);
        assert_eq!(actual, expected);
    }
}
