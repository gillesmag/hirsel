//! Heap access through the executing task's custody and allocation observers.
use crate::context;
pub(crate) mod custody;
mod idle;
use hirsel_rt_kernel::{
    Context,
    funding::Payer,
    task_heap::{Heap, Observation},
};
pub(crate) use idle::idle_wait;
use std::{ptr::NonNull, sync::Arc};

struct HeapObservation;
impl Observation for HeapObservation {
    fn allocated(&self, _pointer: NonNull<u8>, _bytes: usize) {
        #[cfg(all(
            feature = "allocation-count",
            any(test, feature = "charge-observation", feature = "prof")
        ))]
        hirsel_rt_kernel::allocation_count::allocated();
        crate::backing_observation::observe!(allocate, _pointer.as_ptr(), _bytes, TaskHeap);
    }
    fn resized(&self, _pointer: NonNull<u8>, _old: usize, _bytes: usize) {
        crate::backing_observation::observe!(resize, _pointer.as_ptr(), _old, _bytes);
    }
    fn freed(&self, _pointer: NonNull<u8>, _bytes: usize) {
        crate::backing_observation::observe!(free, _pointer.as_ptr(), _bytes);
    }
}

pub(crate) fn new_heap() -> Arc<Heap> {
    Arc::new(Heap::new(custody::current(), &HeapObservation))
}

/// Allocator custody for helper turns in one Place. A heap can still have
/// live slots when its turn ends. Those slots pin their pages and payers.
pub(crate) struct HelperHeaps(std::sync::Mutex<Vec<Arc<Heap>>>);

impl HelperHeaps {
    pub(crate) const fn new() -> Self {
        Self(std::sync::Mutex::new(Vec::new()))
    }

    /// # Safety
    /// All task contexts must detach from the heap before the turn returns.
    pub(crate) unsafe fn with_heap<T>(
        &self,
        workers: usize,
        turn: impl FnOnce(&Arc<Heap>) -> T,
    ) -> T {
        let idle = self.0.lock().unwrap().pop();
        let heap = idle.unwrap_or_else(new_heap);
        let result = turn(&heap);
        let mut stock = self.0.lock().unwrap();
        if stock.len() < workers {
            stock.push(heap);
        } else {
            drop(stock);
            // SAFETY: the turn returned custody. Foreign slots keep their pages.
            unsafe { heap.close() };
        }
        result
    }
}

impl Drop for HelperHeaps {
    fn drop(&mut self) {
        for heap in self.0.get_mut().unwrap().drain(..) {
            // SAFETY: a stocked heap has no dispatcher.
            unsafe { heap.close() };
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn allocate_buffer(
    context: &Context,
    head: Option<usize>,
    size: usize,
) -> Option<NonNull<u8>> {
    // SAFETY: the issuer owns this context and admitted its file buffer before publication.
    let payload = unsafe {
        hirsel_rt_kernel::host::file_buffers::allocate(
            || (context.heap(), unsafe { context.current.payer() }),
            head,
            size,
        )
    }?;
    #[cfg(all(
        feature = "allocation-count",
        not(any(test, feature = "charge-observation", feature = "prof"))
    ))]
    hirsel_rt_kernel::allocation_count::allocated();
    Some(payload)
}
/// Only Linux backs a file buffer from the file ring's registered range.
#[cfg(not(target_os = "linux"))]
pub(crate) fn allocate_buffer(_: &Context, _: Option<usize>, _: usize) -> Option<NonNull<u8>> {
    None
}
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;
    use hirsel_rt_kernel::{Context, block};
    use hirsel_rt_kernel::{
        block::own_prefix,
        extent::page_bytes,
        heap::SLAB,
        task_heap::{
            RELEASE_DELAY_MS, before_foreign_return, purge,
            release::{page_of, try_grow_in_place},
        },
    };
    use std::collections::HashSet;
    use std::ptr;
    use std::sync::Barrier;
    use std::{
        num::NonZeroUsize,
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn trim_and_purge_keep_a_slot_until_its_foreign_return_is_published() {
        const BYTES: usize = 512;
        const CHARGE: u64 = 17;
        const LIMIT: u64 = 1 << 20;
        const MARKER: u64 = 0x517a_83ce_c301_a991;
        let context = context::new(LIMIT);
        let mut blocks: Vec<_> = (0..64)
            .map(|_| block::Block::new(&context, Some(CHARGE), BYTES, 8).unwrap())
            .collect();
        let index = blocks
            .iter()
            .position(|block| block.pointer().addr().get() % SLAB >= 3 * page_bytes())
            .expect("the fixture reaches a third native page");
        let pending = blocks.swap_remove(index).into_raw();
        // SAFETY: the fixture still owns this block and the second word is writable.
        unsafe { pending.cast::<u64>().add(1).write(MARKER) };
        let address = pending.as_ptr().expose_provenance();
        for block in blocks {
            // SAFETY: the owning context consumes each block with its full charge.
            unsafe { block::free_in(&context, block.into_raw(), CHARGE) };
        }

        let paused = Arc::new(Barrier::new(2));
        std::thread::scope(|scope| {
            let gate = paused.clone();
            let foreign = scope.spawn(move || {
                before_foreign_return(move || {
                    gate.wait();
                    gate.wait();
                });
                let pointer = NonNull::new(ptr::with_exposed_provenance_mut(address)).unwrap();
                // SAFETY: this thread owns the transferred slot and charge.
                unsafe { block::free(pointer, CHARGE) };
            });
            paused.wait();
            context.current.drain();
            let refunded = context.available();
            let heap = context.existing_heap().unwrap();
            // SAFETY: the custodian trims while the foreign return owns
            // its unpublished slot. No other thread writes the marker.
            let marker = unsafe {
                heap.trim();
                purge();
                pending.cast::<u64>().add(1).read()
            };
            paused.wait();
            foreign.join().unwrap();
            assert_eq!(refunded, LIMIT, "refund waited for physical publication");
            assert_eq!(marker, MARKER, "purge discarded a slot before publication");
            // SAFETY: the fixture still has exclusive context custody.
            unsafe { heap.trim() };
        });
        context.current.drain();
        assert_eq!(
            context.available(),
            LIMIT,
            "physical collection refunded twice"
        );
    }

    #[test]
    fn concurrent_foreign_returns_to_one_page_reuse_every_slot_once() {
        use hirsel_core_net::SplitMix64;

        const LIMIT: u64 = 4096;
        const COUNT: usize = 8;
        const CHARGE: u64 = 5;
        for seed in 0..32 {
            let context = context::new(LIMIT);
            let payer = unsafe { context.current.payer() };
            let allocate = || {
                block::admit_storage(payer, Some(CHARGE)).unwrap();
                hirsel_rt_kernel::task_heap::allocation::allocate(
                    &context,
                    payer,
                    16,
                    8,
                    block::PLAIN,
                    true,
                )
            };
            let mut slots = [0; COUNT];
            for address in &mut slots {
                *address = allocate().as_ptr().expose_provenance();
            }
            let original = HashSet::from(slots);
            let mut choice = SplitMix64::new(seed, 0);
            let gate = Arc::new(Barrier::new(COUNT));
            std::thread::scope(|scope| {
                for address in slots {
                    let gate = gate.clone();
                    let yields = choice.choose(4);
                    scope.spawn(move || {
                        before_foreign_return(move || {
                            // Every producer reads the same queue head before
                            // any can publish. Retry must retain every slot.
                            gate.wait();
                            for _ in 0..yields {
                                std::thread::yield_now();
                            }
                        });
                        let pointer =
                            NonNull::new(ptr::with_exposed_provenance_mut(address)).unwrap();
                        // SAFETY: each producer owns its distinct slot and exact charge.
                        unsafe { block::free(pointer, CHARGE) };
                    });
                }
            });
            context.current.drain();
            assert_eq!(context.available(), LIMIT, "seed {seed}");
            let heap = context.existing_heap().unwrap();
            // SAFETY: this thread is the open context's sole custodian.
            unsafe { heap.collect_returns() };
            let reused: [_; COUNT] = std::array::from_fn(|_| allocate());
            assert_eq!(context.available(), LIMIT - COUNT as u64 * CHARGE);
            assert_eq!(
                reused
                    .iter()
                    .map(|p| p.addr().get())
                    .collect::<HashSet<_>>(),
                original,
                "a return was lost or a slot was reused twice at seed {seed}",
            );
            for pointer in reused {
                // SAFETY: the owner transfers each distinct reused slot exactly once.
                unsafe { block::free_in(&context, pointer, CHARGE) };
            }
            assert_eq!(context.available(), LIMIT, "seed {seed}");
        }
    }

    #[test]
    fn mixed_payers_keep_their_refunds_across_foreign_return_and_slot_reuse() {
        for bytes in [24, 1024] {
            mixed_payers(bytes);
        }
    }

    fn mixed_payers(bytes: usize) {
        use hirsel_rt_kernel::limit::Capacity;

        // The budget ledger below follows the supplied grants, charges and
        // refunds. No physical allocator counter is part of the oracle.
        fn balance(payer: Payer, available: u64, outstanding: u64) {
            // SAFETY: the fixture owns the active payer or its live blocks;
            // no peer is using its table during the snapshot.
            let record = unsafe { &*payer.record_pointer() };
            assert_eq!(
                (record.available, record.outstanding),
                (available, outstanding)
            );
            let requested = available + 1;
            assert_eq!(
                payer.admit(Some(requested)),
                Err(Capacity {
                    requested,
                    available
                })
            );
        }

        fn foreign_return(block: block::Block) {
            let charge = block.charge();
            let address = block.into_raw().as_ptr().expose_provenance();
            std::thread::spawn(move || {
                let foreign = context::new(64);
                let anchor = block::Block::new(&foreign, Some(1), 24, 8).unwrap();
                let returned = NonNull::new(ptr::with_exposed_provenance_mut(address)).unwrap();
                // SAFETY: the foreign custodian owns both live slots, one
                // transferred from the other heap and one of its own.
                unsafe {
                    block::free_in(&foreign, returned, charge);
                    block::free_in(&foreign, anchor.into_raw(), 1);
                }
                assert_eq!(foreign.available(), 64);
            })
            .join()
            .unwrap();
        }

        // A deliberately misrouted refund can corrupt the retired-domain sum.
        // Keep cleanup from aborting over the original arithmetic assertion.
        let mut context = std::mem::ManuallyDrop::new(context::new(128));
        let root = unsafe { context.current.payer() };
        context.limit_enter(64).unwrap();
        let a = unsafe { context.current.payer() };
        balance(root, 64, 0);
        balance(a, 64, 0);
        let a1 = block::Block::new(&context, Some(7), bytes, 8).unwrap();
        balance(a, 57, 7);

        context.limit_enter(24).unwrap();
        let b = unsafe { context.current.payer() };
        balance(a, 33, 7);
        balance(b, 24, 0);
        let b1 = block::Block::new(&context, Some(11), bytes, 8).unwrap();
        balance(a, 33, 7);
        balance(b, 13, 11);
        let a2 = block::Block::paid(&context, a, Some(6), bytes, 8, block::PLAIN).unwrap();
        balance(a, 27, 13);
        balance(b, 13, 11);
        let b2 = block::Block::new(&context, Some(5), bytes, 8).unwrap();
        balance(a, 27, 13);
        balance(b, 8, 16);
        // SAFETY: all four blocks pin their slab descriptors.
        unsafe {
            let page = page_of(a1.pointer());
            for block in [&b1, &a2, &b2] {
                assert_eq!(page_of(block.pointer()), page);
            }
        }

        let mut addresses = [&a1, &a2, &b1, &b2].map(|block| block.pointer().addr().get());
        addresses.sort_unstable();
        for pair in addresses.windows(2) {
            assert!(pair[1] - pair[0] >= bytes, "live payloads overlap");
        }
        foreign_return(a1);
        balance(a, 27, 13);
        balance(b, 8, 16);
        // Hold another handle across scope exit so the last handle takes the
        // general retirement path while both of B's blocks remain live.
        let b_handle = context.current.clone();
        let b_address = b.record_pointer();
        context.limit_exit();
        drop(b_handle);
        balance(a, 35, 13);

        context.limit_enter(10).unwrap();
        let c = unsafe { context.current.payer() };
        assert_ne!(
            c.record_pointer(),
            b_address,
            "reused a payer with 16 outstanding bytes"
        );
        balance(a, 25, 13);
        balance(c, 10, 0);
        context.limit_exit();
        balance(a, 35, 13);

        context.current.drain();
        balance(a, 42, 6);
        // SAFETY: B's two blocks still pin its forwarding record.
        assert_eq!(unsafe { (*b_address).outstanding }, 16);
        foreign_return(b1);
        balance(a, 42, 6);
        // SAFETY: B's second block and the pending refund keep B occupied.
        assert_eq!(unsafe { (*b_address).outstanding }, 16);
        context.current.drain();
        balance(a, 53, 6);
        // SAFETY: B's second block still pins the slot.
        assert_eq!(unsafe { (*b_address).outstanding }, 5);
        // SAFETY: the owner frees B's final live block exactly once.
        unsafe { block::free_in(&context, b2.into_raw(), 5) };
        balance(a, 58, 6);

        context.limit_enter(9).unwrap();
        let d = unsafe { context.current.payer() };
        assert_eq!(
            d.record_pointer(),
            b_address,
            "settled payer was not reused"
        );
        balance(a, 49, 6);
        balance(d, 9, 0);
        let d1 = block::Block::new(&context, Some(4), bytes, 8).unwrap();
        balance(a, 49, 6);
        balance(d, 5, 4);
        // Collect A's and B's already settled slots while D occupies B's
        // old record. Their stale tag words cannot settle anything again.
        // SAFETY: the fixture has sole physical custody of its open heap.
        unsafe { context.existing_heap().unwrap().trim() };
        balance(a, 49, 6);
        balance(d, 5, 4);

        // SAFETY: the owner frees D's slot exactly once, with its charge.
        unsafe { block::free_in(&context, d1.into_raw(), 4) };
        balance(d, 9, 0);
        context.limit_exit();
        balance(a, 58, 6);
        foreign_return(a2);
        balance(a, 58, 6);
        context.current.drain();
        balance(a, 64, 0);
        context.limit_exit();
        balance(root, 128, 0);
        drop(std::mem::ManuallyDrop::into_inner(context));
    }

    /// The inline path takes a head page's last slot and leaves the full page
    /// linked. Only the head may be full while linked: before another page
    /// goes first, or the class's list is filed, the full head leaves the
    /// lists. A full page left behind the head is relinked by its next free
    /// while still listed, which cycles the list or hands a slot out twice.
    #[test]
    fn a_full_head_leaves_the_lists_before_another_page_goes_first() {
        const LIMIT: u64 = 1 << 24;
        const BYTES: usize = 40;
        let context = context::new(LIMIT);
        let heap = context.heap();
        let payer = unsafe { context.current.payer() };
        let allocate = || {
            block::admit_storage(payer, Some(BYTES as u64)).unwrap();
            hirsel_rt_kernel::task_heap::allocation::allocate(
                &context,
                payer,
                BYTES,
                8,
                block::PLAIN,
                false,
            )
        };
        // SAFETY: each block is live and freed once with its full charge.
        let free =
            |pointer: NonNull<u8>| unsafe { block::free_in(&context, pointer, BYTES as u64) };
        // A slab page's (full, head) state.
        let state = |pointer: NonNull<u8>| {
            // SAFETY: the block is live, so its page is; this thread is the
            // heap's only user and holds no borrow of the slots.
            unsafe { Some(page_of(pointer).as_ref().slot_state()) }
        };
        // Every listed page is listed once with matching back links, and
        // only a current list's first page may be full.
        let check = || {
            unsafe { heap.check_lists() };
        };
        let mut live = Vec::new();
        // Fill pages until a full head is linked while an earlier full page is out.
        let (out, head) = loop {
            let pointer = allocate();
            live.push(pointer);
            if state(pointer) == Some((true, true))
                && let Some(&out) = live.iter().find(|&&q| state(q) == Some((true, false)))
            {
                break (out, pointer);
            }
        };
        check();
        // The out page's free links it first, ahead of the full head.
        free(out);
        live.retain(|&pointer| pointer != out);
        check();
        // The head's free finds it out of the lists, or relinks a listed page.
        free(head);
        live.retain(|&pointer| pointer != head);
        check();
        for _ in 0..4096 {
            live.push(allocate());
        }
        check();
        let mut addresses: Vec<_> = live.iter().map(|pointer| pointer.addr().get()).collect();
        addresses.sort_unstable();
        addresses.dedup();
        assert_eq!(addresses.len(), live.len(), "a slot was handed out twice");
        live.into_iter().for_each(free);
        assert_eq!(context.available(), LIMIT);
    }

    fn resident_pages(base: NonNull<u8>, len: usize) -> usize {
        let mut flags = vec![0; len / page_bytes()];
        // SAFETY: mincore queries residency without touching pages, including
        // after an emptied arena range was unmapped.
        if unsafe { libc::mincore(base.as_ptr().cast(), len, flags.as_mut_ptr()) } != 0 {
            return 0;
        }
        flags.into_iter().filter(|flag| flag & 1 != 0).count()
    }

    fn resident(payload: NonNull<u8>) -> bool {
        resident_pages(payload, page_bytes()) != 0
    }

    fn mapping(payload: NonNull<u8>) -> (NonNull<u8>, usize) {
        // SAFETY: the owned buffer pins its backing until free, and the cache
        // retains the reservation during the observations below.
        unsafe { page_of(payload).as_ref().dedicated_span() }
    }

    #[test]
    fn fresh_dedicated_reserves_fault_only_on_use() {
        const BYTES: usize = 2 << 20;
        const LIMIT: u64 = 6 * BYTES as u64;
        if crate::test_process::run_isolated(
            "task_heap::tests::fresh_dedicated_reserves_fault_only_on_use",
        ) {
            return;
        }
        let context = context::new(LIMIT);
        let payer = unsafe { context.current.payer() };
        let mut live = Vec::new();
        for kind in [block::PLAIN, block::GRAPH, block::RESOURCE] {
            for growable in [false, true] {
                block::admit_storage(payer, Some(BYTES as u64)).unwrap();
                let payload = hirsel_rt_kernel::task_heap::allocation::allocate(
                    &context, payer, BYTES, 8, kind, growable,
                );
                assert_eq!(resident_pages(payload, BYTES), 0);
                // SAFETY: the test owns the newly admitted payload through release.
                unsafe { payload.as_ptr().write_volatile(1) };
                assert_eq!(resident_pages(payload, BYTES), 1);
                live.push(payload);
            }
        }
        assert_eq!(context.available(), 0);
        for payload in live {
            // SAFETY: return the original slot and its entire charge exactly once.
            unsafe { block::free_in(&context, payload, BYTES as u64) };
        }
        assert_eq!(context.available(), LIMIT);
    }

    #[test]
    fn emptied_dedicated_pages_stay_resident_within_the_peak_until_idle() {
        // Any idle worker in the process can purge these pages.
        if crate::test_process::run_isolated(
            "task_heap::tests::emptied_dedicated_pages_stay_resident_within_the_peak_until_idle",
        ) {
            return;
        }
        const SMALL: usize = 64 * 1024;
        const LARGE: usize = 1024 * 1024;
        const OVERSIZED: usize = 8 * LARGE;
        let context = context::new(OVERSIZED as u64);
        let payer = unsafe { context.current.payer() };
        let heap = context.heap();
        let allocate_unwritten = |bytes, kind| {
            block::admit_storage(payer, Some(bytes as u64)).unwrap();
            hirsel_rt_kernel::task_heap::allocation::allocate(&context, payer, bytes, 8, kind, true)
        };
        let allocate = |bytes, kind| {
            let pointer = allocate_unwritten(bytes, kind);
            // SAFETY: this test owns the new buffer and initializes its first page.
            unsafe { pointer.as_ptr().write_bytes(0x5a, 4096) };
            pointer
        };
        let free = |pointer, bytes| {
            // SAFETY: the test transfers ownership with its full admitted charge.
            unsafe { block::free_in(&context, pointer, bytes as u64) };
            assert_eq!(context.available(), OVERSIZED as u64);
        };

        // An emptied page keeps its payload resident for the next block.
        let small = allocate(SMALL, block::PLAIN);
        free(small, SMALL);
        assert!(resident(small));
        let reused = allocate(SMALL, block::PLAIN);
        assert_eq!(reused, small);
        free(reused, SMALL);

        // 1 MiB cannot reuse the 8 KiB page and raises the peak to 1 MiB, so
        // keeping the 8 KiB page would hold more than the peak.
        let large = allocate(LARGE, block::PLAIN);
        let (base, len) = mapping(large);
        // SAFETY: the test owns LARGE writable bytes.
        unsafe { large.add(page_bytes()).write(0x5a) };
        assert!(!resident(small));
        free(large, LARGE);
        assert!(resident(large));

        // A different stride that fits the resident mapping reuses it without
        // faulting, and MEM-21 charges the new request independently of its backing.
        const MEDIUM: usize = LARGE / 2;
        let medium = allocate_unwritten(MEDIUM, block::PLAIN);
        // SAFETY: the second page lies within MEDIUM. Allocation itself
        // touches the first page to thread the slot, so observe the second.
        assert!(
            resident(unsafe { medium.add(page_bytes()) }),
            "a compatible dedicated page lost residency before reuse"
        );
        assert_eq!(medium, large);
        assert_eq!(context.available(), (OVERSIZED - MEDIUM) as u64);
        free(medium, MEDIUM);
        // The original stride comes back to the same warm extent, though the
        // smaller block reused it last.
        let large_again = allocate_unwritten(LARGE, block::PLAIN);
        assert_eq!(large_again, large);
        // SAFETY: the second page lies within LARGE.
        assert!(
            resident(unsafe { large_again.add(page_bytes()) }),
            "an extent last reused at a smaller stride lost residency"
        );
        free(large_again, LARGE);

        // However long the heap stays busy, its payload stays until a worker idles.
        purge();
        assert_eq!(heap.retained_bytes(), 0);
        assert_eq!(resident_pages(base, len), 0);

        // A repeated growth sequence starts small and needs its previously
        // touched larger extent again. Admit the full replacement charge
        // before growth and refund the old charge when the extent commits.
        const GROWN: usize = 8 * SMALL;
        let grow = |pointer: NonNull<u8>| {
            block::admit_storage(payer, Some(GROWN as u64)).unwrap();
            // SAFETY: the test owns the slot and admitted the replacement.
            assert!(unsafe { try_grow_in_place(heap, pointer, payer, GROWN, 8, block::PLAIN) });
            payer.settle(SMALL as u64);
            assert_eq!(context.available(), (OVERSIZED - GROWN) as u64);
            // SAFETY: the returned page is within the grown payload.
            unsafe { pointer.add(GROWN - page_bytes()) }
        };
        let start = allocate_unwritten(SMALL, block::PLAIN);
        let tail = grow(start);
        // SAFETY: the test owns GROWN writable bytes.
        unsafe { tail.write(0x5a) };
        free(start, GROWN);
        // An unrelated request can use a compatible ungrown mapping. It
        // must leave the reservation for the upcoming growth sequence.
        let unrelated = allocate_unwritten(GROWN / 2, block::PLAIN);
        free(unrelated, GROWN / 2);
        let start_again = allocate_unwritten(SMALL, block::PLAIN);
        assert!(
            resident(grow(start_again)),
            "restarting growth lost residency at the end of the grown extent"
        );
        free(start_again, GROWN);
        purge();

        // A smaller, prefix-bearing extent has to use a separate extent.
        // It remains warm while a retained grown reservation regrows in place
        // in the same burst.
        let recent = allocate(SMALL, block::GRAPH);
        free(recent, SMALL);
        let regrow = allocate_unwritten(SMALL, block::PLAIN);
        let _ = grow(regrow);
        free(regrow, GROWN);
        let regrow_again = allocate_unwritten(SMALL, block::PLAIN);
        let _ = grow(regrow_again);
        assert!(
            resident(recent),
            "reusing a reservation discarded the recent extent"
        );
        free(regrow_again, GROWN);
        purge();

        // A GRAPH buffer's cleanup frame uses the preceding native page;
        // release discards that page too, and purge unmaps the emptied range.
        let graph = allocate(OVERSIZED, block::GRAPH);
        let (base, len) = mapping(graph);
        // SAFETY: the exclusive buffer owns its reserved cleanup frame.
        unsafe { graph.as_ptr().sub(own_prefix(block::GRAPH)).write(0x5a) };
        let prefix_page = unsafe { graph.sub(page_bytes()) };
        free(graph, OVERSIZED);
        assert!(resident(prefix_page));
        purge();
        let resident = resident_pages(base, len);
        assert_eq!(
            resident, 0,
            "released graph mapping retained {resident} native pages"
        );
        let graph_again = allocate(OVERSIZED, block::GRAPH);
        free(graph_again, OVERSIZED);
        slab_residency_until_idle();
    }

    fn slab_residency_until_idle() {
        const BYTES: usize = 24 * 1024;
        const SLABS: usize = 12;
        // The 24 KiB payload and payer tag round to a 28 KiB stride. Two
        // slots fit per 64 KiB slab, leaving eleven detached slabs and one
        // class spare when all 24 blocks are freed.
        const LIMIT: u64 = (SLABS * 2 * BYTES) as u64;
        let context = context::new(LIMIT);
        let payer = unsafe { context.current.payer() };
        let heap = context.heap();
        let burst = || -> Vec<_> {
            (0..SLABS * 2)
                .map(|_| {
                    block::admit_storage(payer, Some(BYTES as u64)).unwrap();
                    hirsel_rt_kernel::task_heap::allocation::allocate(
                        &context,
                        payer,
                        BYTES,
                        8,
                        block::PLAIN,
                        false,
                    )
                })
                .collect()
        };
        let free = |blocks: Vec<NonNull<u8>>| {
            for pointer in blocks {
                // SAFETY: each slot belongs to this heap and carries the admitted charge.
                unsafe { block::free_in(&context, pointer, BYTES as u64) };
            }
            assert_eq!(context.available(), LIMIT);
        };
        let probes = |blocks: &[NonNull<u8>]| {
            let mut pages: Vec<_> = blocks
                .iter()
                .map(|&pointer| {
                    let base = pointer.addr().get() & !(SLAB - 1);
                    pointer.with_addr(NonZeroUsize::new(base + page_bytes()).unwrap())
                })
                .collect();
            pages.sort_unstable();
            pages.dedup();
            pages
        };
        let count_resident = |pages: &[NonNull<u8>]| {
            pages
                .iter()
                .filter(|page| {
                    let mut flag = 0;
                    // SAFETY: mincore queries residency without touching the
                    // page, including after a fully empty range was unmapped.
                    let mapped =
                        unsafe { libc::mincore(page.as_ptr().cast(), page_bytes(), &mut flag) };
                    mapped == 0 && flag & 1 != 0
                })
                .count()
        };

        let first = burst();
        for pointer in &first {
            // SAFETY: the first burst owns every slot and touches its payload.
            unsafe { pointer.as_ptr().write_bytes(0x5a, BYTES) };
        }
        let pages = probes(&first);
        assert_eq!(pages.len(), SLABS);
        assert_eq!(context.available(), 0);
        free(first);
        assert_eq!(count_resident(&pages), SLABS);
        assert!(matches!(idle_wait(-1, false), (RELEASE_DELAY_MS, Some(_))));
        let second = burst();
        assert_eq!(probes(&second), pages);
        assert_eq!(count_resident(&pages), SLABS);
        free(second);

        // Also cover a small class that never spread beyond its header page.
        let small = || {
            block::admit_storage(payer, Some(8)).unwrap();
            hirsel_rt_kernel::task_heap::allocation::allocate(
                &context,
                payer,
                8,
                8,
                block::PLAIN,
                false,
            )
        };
        let slot = small();
        let header = slot.with_addr(NonZeroUsize::new(slot.addr().get() & !(SLAB - 1)).unwrap());
        // SAFETY: the test owns this admitted slot.
        unsafe { block::free_in(&context, slot, 8) };
        assert_eq!(count_resident(&[header]), 1);

        // SAFETY: the test has custody across both idle boundaries.
        unsafe { heap.trim() };
        assert_eq!(count_resident(&[header]), 1);
        unsafe { heap.release_spares() };
        purge();
        assert_eq!(count_resident(&pages), 0);
        assert_eq!(count_resident(&[header]), 0, "idle class spare");
        let slot = small();
        // SAFETY: the class can allocate and release again after idle.
        unsafe { block::free_in(&context, slot, 8) };
    }

    fn proc_maps_count() -> usize {
        std::fs::read_to_string("/proc/self/maps")
            .unwrap()
            .lines()
            .count()
    }

    /// Bound each range by two VMAs and count geometric ranges from the minimum
    /// reservation. A larger first reservation needs fewer ranges for the same load.
    fn shard_vma_bound(bytes: usize) -> usize {
        let min_range = hirsel_rt_kernel::heap::MIN_RANGE_GRANULES * SLAB;
        let units = bytes.div_ceil(min_range).max(1);
        let log2_ceil = usize::BITS as usize - (units - 1).leading_zeros() as usize;
        2 * (log2_ceil + 2)
    }

    #[test]
    fn task_heap_vma_count_stays_logarithmic_at_hundreds_of_mb() {
        if crate::test_process::run_isolated(
            "task_heap::tests::task_heap_vma_count_stays_logarithmic_at_hundreds_of_mb",
        ) {
            return;
        }
        const EIGHT_KIB: usize = 8 * 1024;
        const FOUR_KIB: usize = 4 * 1024;
        const LARGE: usize = 128 * 1024;
        const N_8K: usize = 16_384; // 128 MiB of 8 KiB growable blocks
        const N_4K: usize = 32_768; // 128 MiB of 4 KiB blocks
        const N_128K: usize = 1_024; // 128 MiB of 128 KiB growable blocks
        const PAYLOAD: usize = N_8K * EIGHT_KIB + N_4K * FOUR_KIB + N_128K * LARGE;
        const GROW_END: usize = 64 << 20;
        const LIMIT: u64 = (PAYLOAD + 2 * GROW_END) as u64;

        let mut live_8k = Vec::with_capacity(N_8K);
        let mut live_4k = Vec::with_capacity(N_4K);
        let mut live_128k = Vec::with_capacity(N_128K);
        let before = proc_maps_count();
        let context = context::new(LIMIT);
        let payer = unsafe { context.current.payer() };
        let alloc = |bytes: usize, growable: bool, mark: u8| {
            block::admit_storage(payer, Some(bytes as u64)).unwrap();
            let ptr = hirsel_rt_kernel::task_heap::allocation::allocate(
                &context,
                payer,
                bytes,
                8,
                block::PLAIN,
                growable,
            );
            // SAFETY: the newly allocated block owns `bytes` writable bytes.
            unsafe { ptr.as_ptr().write(mark) };
            ptr
        };
        for _ in 0..N_8K {
            live_8k.push(alloc(EIGHT_KIB, true, 0x33));
        }
        for _ in 0..N_4K {
            live_4k.push(alloc(FOUR_KIB, false, 0x44));
        }
        for _ in 0..N_128K {
            live_128k.push(alloc(LARGE, true, 0x55));
        }
        #[repr(C)]
        struct Carrier {
            data: *mut u8,
            len: u64,
            capacity: u64,
        }
        let mut carrier = Carrier {
            data: alloc(EIGHT_KIB, true, 0x66).as_ptr(),
            len: 0,
            capacity: EIGHT_KIB as u64,
        };
        let mut cap = EIGHT_KIB;
        while cap < GROW_END {
            let next = cap * 2;
            // SAFETY: the fixture owns `carrier` and supplies exact charges.
            let grown = unsafe {
                hirsel_rt_kernel::growth::replace(
                    &context,
                    (&raw mut carrier).cast(),
                    next,
                    8,
                    next as u64,
                    next as u64,
                    0,
                    cap as u64,
                    false,
                    block::PLAIN,
                    true,
                )
                .unwrap()
            };
            // SAFETY: the grown buffer owns `next` writable bytes.
            unsafe { grown.as_ptr().add(next - 1).write(0x66) };
            cap = next;
        }
        let peak = proc_maps_count();
        let delta = peak.saturating_sub(before);
        let bound = shard_vma_bound((PAYLOAD + GROW_END) * 3 / 2);
        assert!(
            delta <= bound,
            "one task heap at {} MiB added {delta} VMAs (before={before}, peak={peak}), bound {bound}",
            (PAYLOAD + GROW_END) >> 20,
        );
        let remaining = context.available();
        assert_eq!(
            block::admit_storage(payer, Some(remaining + 1)),
            Err(hirsel_rt_kernel::limit::Capacity {
                requested: remaining + 1,
                available: remaining
            })
        );
        // SAFETY: every pointer is live and freed once with its exact charge.
        unsafe {
            block::free_in(
                &context,
                NonNull::new(carrier.data).unwrap(),
                GROW_END as u64,
            );
            for ptr in live_8k {
                block::free_in(&context, ptr, EIGHT_KIB as u64);
            }
            for ptr in live_4k {
                block::free_in(&context, ptr, FOUR_KIB as u64);
            }
            for ptr in live_128k {
                block::free_in(&context, ptr, LARGE as u64);
            }
        }
        assert_eq!(context.available(), LIMIT);
        drop(context);
        purge();
        let after = proc_maps_count();
        assert!(
            after <= before + 4,
            "emptied task heap left VMAs: before={before}, after={after}"
        );
    }

    #[test]
    fn multi_unit_task_heaps_keep_vma_count_bounded_across_many_units() {
        if crate::test_process::run_isolated(
            "task_heap::tests::multi_unit_task_heaps_keep_vma_count_bounded_across_many_units",
        ) {
            return;
        }
        use std::sync::atomic::AtomicBool;
        const UNITS: usize = 64;
        const WORKERS: usize = 8;
        const EIGHT_KIB: usize = 8 * 1024;
        const PER_UNIT: usize = 512; // 4 MiB per unit -> 256 MiB across 64 units
        const UNIT_BYTES: u64 = (PER_UNIT * EIGHT_KIB) as u64;

        let before = proc_maps_count();
        let ready = AtomicUsize::new(0);
        let done = AtomicBool::new(false);
        let peak_maps = AtomicUsize::new(0);
        #[inline(never)]
        fn alloc_one(context: &Context, bytes: usize) -> NonNull<u8> {
            let payer = unsafe { context.current.payer() };
            block::admit_storage(payer, Some(bytes as u64)).unwrap();
            let ptr = hirsel_rt_kernel::task_heap::allocation::allocate(
                context,
                payer,
                bytes,
                8,
                block::PLAIN,
                true,
            );
            // SAFETY: the block owns `bytes` writable bytes.
            unsafe { ptr.as_ptr().write(0x77) };
            ptr
        }
        #[inline(never)]
        fn free_one(context: &Context, ptr: NonNull<u8>, bytes: usize) {
            // SAFETY: each block is live and owned by this unit's context.
            unsafe { block::free_in(context, ptr, bytes as u64) };
        }
        let status = crate::units::launch(UNITS, WORKERS, 0, 0, &|| {
            let context = context::with_unit_heap(UNIT_BYTES, context::default_keys());
            let mut blocks = Vec::with_capacity(PER_UNIT);
            for _ in 0..PER_UNIT {
                blocks.push(alloc_one(&context, EIGHT_KIB));
            }
            if ready.fetch_add(1, Ordering::AcqRel) + 1 == UNITS {
                peak_maps.store(proc_maps_count(), Ordering::Release);
                done.store(true, Ordering::Release);
            } else {
                while !done.load(Ordering::Acquire) {
                    crate::units::maybe_yield();
                }
            }
            for ptr in blocks {
                free_one(&context, ptr, EIGHT_KIB);
            }
            assert_eq!(context.available(), UNIT_BYTES);
            0
        });
        assert_eq!(status, 0);
        let peak = peak_maps.load(Ordering::Acquire);
        let delta = peak.saturating_sub(before);
        let shards = hirsel_rt_kernel::shards::SHARD_COUNT;
        let heap_bound =
            shards * shard_vma_bound(((UNITS * PER_UNIT * EIGHT_KIB) * 3 / 2) / shards);
        let stack_bound = 4 * UNITS + 8 * (WORKERS + 1);
        let bound = heap_bound + stack_bound;
        assert!(
            delta <= bound,
            "{UNITS} units holding {} MiB added {delta} VMAs (before={before}, peak={peak}), bound {bound}",
            (UNITS * PER_UNIT * EIGHT_KIB) >> 20,
        );
    }
}
