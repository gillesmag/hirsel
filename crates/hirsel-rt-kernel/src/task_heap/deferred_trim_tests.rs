use super::*;
use crate::{block, context};
use std::sync::Mutex;
use std::time::Duration;

static DEFERRED_TEST_LOCK: Mutex<()> = Mutex::new(());

fn make_pending_spread_slab(ctx: &crate::Context) -> NonNull<u8> {
    const SLOT_BYTES: usize = 512;
    const COUNT: usize = 100;
    let blocks: Vec<_> = (0..COUNT)
        .map(|_| {
            let b = block::Block::new(ctx, Some(SLOT_BYTES as u64), SLOT_BYTES, 8).unwrap();
            // SAFETY: freshly allocated writable block of `SLOT_BYTES`.
            unsafe { b.pointer().as_ptr().write_bytes(0x5a, SLOT_BYTES) };
            b
        })
        .collect();
    let probe_addr = (blocks[0].pointer().addr().get() & !(SLAB - 1)) + page_bytes();
    let probe = NonNull::new(ptr::with_exposed_provenance_mut(probe_addr)).unwrap();
    for b in blocks {
        // SAFETY: owning context frees each block once with its exact charge.
        unsafe { block::free_in(ctx, b.into_raw(), SLOT_BYTES as u64) };
    }
    probe
}

fn non_header_resident_pages(probe: NonNull<u8>) -> usize {
    let native = page_bytes();
    // SAFETY: `probe` starts at `slab_base + native` inside a live slab mapping.
    unsafe { crate::host::resident_pages(probe.addr().get(), SLAB - native) }
}

#[test]
fn quick_rewake_skips_madv_dontneed_and_decrements_global_counter() {
    let _guard = DEFERRED_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(deferred_trim_bytes(), 0);

    let ctx = context::new(1 << 20);
    let probe = make_pending_spread_slab(&ctx);
    let heap = ctx.existing_heap().unwrap();
    assert!(non_header_resident_pages(probe) >= 2);

    // SAFETY: sole custodian of this test context's open heap.
    let due = unsafe { heap.park_trim() };
    assert!(
        due.is_some(),
        "under-cap park must defer trim with deadline"
    );
    let reserved = deferred_trim_bytes();
    assert!(reserved > 0 && reserved <= DEFERRED_TRIM_CAP_BYTES);
    assert!(
        non_header_resident_pages(probe) >= 2,
        "deferred park must not discard pages immediately"
    );

    // SAFETY: sole custodian of this test context's open heap.
    unsafe { heap.finish_park_trim() };
    assert_eq!(deferred_trim_bytes(), 0);
    assert!(heap.deferred_trim_due().is_none());
    assert!(
        non_header_resident_pages(probe) >= 2,
        "quick re-wake must skip MADV_DONTNEED and retain hot pages"
    );

    drop(ctx);
    assert_eq!(deferred_trim_bytes(), 0);
}

#[test]
fn staying_parked_past_release_delay_trims_once_and_zeroes_counter() {
    let _guard = DEFERRED_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(deferred_trim_bytes(), 0);

    let ctx = context::new(1 << 20);
    let probe = make_pending_spread_slab(&ctx);
    let heap = ctx.existing_heap().unwrap();
    assert!(non_header_resident_pages(probe) >= 2);

    // SAFETY: sole custodian of this test context's open heap.
    let due = unsafe { heap.park_trim() };
    assert!(due.is_some());
    assert!(deferred_trim_bytes() > 0);

    std::thread::sleep(Duration::from_millis(RELEASE_DELAY_MS as u64 + 25));

    // SAFETY: sole custodian of this test context's open heap.
    unsafe { heap.finish_park_trim() };
    assert_eq!(deferred_trim_bytes(), 0);
    assert!(heap.deferred_trim_due().is_none());
    assert!(
        !unsafe { heap.pending() },
        "trimmed heap must clear pending state"
    );
    assert_eq!(
        non_header_resident_pages(probe),
        0,
        "staying parked past RELEASE_DELAY_MS must discard non-header slab pages"
    );

    assert!(unsafe { heap.park_trim() }.is_none());
    assert_eq!(deferred_trim_bytes(), 0);

    drop(ctx);
    assert_eq!(deferred_trim_bytes(), 0);
}

#[test]
fn cap_overflow_trims_immediately_and_never_exceeds_cap() {
    let _guard = DEFERRED_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(deferred_trim_bytes(), 0);

    let per_slab = SLAB - page_bytes();
    let count = DEFERRED_TRIM_CAP_BYTES / per_slab + 12;
    let mut contexts = Vec::with_capacity(count);
    let mut deferred_count = 0usize;
    let mut immediate_count = 0usize;
    let mut peak = 0usize;

    for _ in 0..count {
        let ctx = context::new(1 << 20);
        let probe = make_pending_spread_slab(&ctx);
        let heap = ctx.existing_heap().unwrap();
        // SAFETY: sole custodian of this test context's open heap.
        let due = unsafe { heap.park_trim() };
        let used = deferred_trim_bytes();
        assert!(
            used <= DEFERRED_TRIM_CAP_BYTES,
            "deferred bytes {used} exceeded cap {DEFERRED_TRIM_CAP_BYTES}"
        );
        peak = peak.max(used);
        if due.is_some() {
            deferred_count += 1;
            assert!(non_header_resident_pages(probe) >= 2);
        } else {
            immediate_count += 1;
            assert_eq!(
                non_header_resident_pages(probe),
                0,
                "over-cap park must trim immediately"
            );
        }
        contexts.push(ctx);
    }

    assert!(deferred_count > 0);
    assert!(
        immediate_count >= 10,
        "expected cap overflow to trigger immediate trims, got {immediate_count}"
    );
    assert!(peak > DEFERRED_TRIM_CAP_BYTES - SLAB);
    assert!(peak <= DEFERRED_TRIM_CAP_BYTES);

    drop(contexts);
    assert_eq!(deferred_trim_bytes(), 0);
}

#[test]
fn unit_exit_cancel_and_helper_heaps_release_reservation_cleanly() {
    let _guard = DEFERRED_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(deferred_trim_bytes(), 0);

    {
        let ctx = context::new(1 << 20);
        let _probe = make_pending_spread_slab(&ctx);
        let heap = ctx.existing_heap().unwrap();
        assert!(unsafe { heap.park_trim() }.is_some());
        assert!(deferred_trim_bytes() > 0);
    }
    assert_eq!(deferred_trim_bytes(), 0);

    let stock = executing::HelperHeaps::new();
    let probe = unsafe {
        stock.with_heap(2, |heap| {
            let mut ctx = context::new(1 << 20);
            ctx.share_heap(Arc::clone(heap));
            let probe = make_pending_spread_slab(&ctx);
            assert!(heap.park_trim().is_some());
            ctx.detach_shared_heap();
            probe
        })
    };
    assert!(deferred_trim_bytes() > 0);
    assert!(non_header_resident_pages(probe) >= 2);

    unsafe {
        stock.with_heap(2, |heap| {
            assert_eq!(deferred_trim_bytes(), 0);
            assert!(non_header_resident_pages(probe) >= 2);
            assert!(heap.park_trim().is_some());
        });
    }
    assert!(deferred_trim_bytes() > 0);

    std::thread::sleep(Duration::from_millis(RELEASE_DELAY_MS as u64 + 25));

    unsafe {
        stock.with_heap(2, |heap| {
            assert_eq!(deferred_trim_bytes(), 0);
            assert_eq!(non_header_resident_pages(probe), 0);
            assert!(!heap.pending());
            let mut ctx = context::new(1 << 20);
            ctx.share_heap(Arc::clone(heap));
            let _ = make_pending_spread_slab(&ctx);
            assert!(heap.park_trim().is_some());
            ctx.detach_shared_heap();
        });
    }
    assert!(deferred_trim_bytes() > 0);
    drop(stock);
    assert_eq!(deferred_trim_bytes(), 0);
}
